// Layer 1 Defense-in-Depth: Static Acorn AST Gate & Workflow Input Bounds
// (Track D, Slice D2).
//
// Strictly Electron-free:
// - Enforces <= 64 KiB UTF-8 script size cap BEFORE parsing.
// - Parses wrapped `(async () => {\n${source}\n})()` with Acorn (strict script mode)
//   and verifies wrapper structural integrity so a script cannot close the wrapper early.
// - Rejects `import`/`export`, dynamic `import()`, `import.meta`, `with`, `debugger`,
//   `eval`, `Function`/`AsyncFunction`/`GeneratorFunction`/`AsyncGeneratorFunction`,
//   `WebAssembly`, `process`, `require`, `Buffer`, `SharedArrayBuffer`, `Atomics`,
//   `fetch`, timers, nested `async` functions/arrows/generators, and direct
//   `.constructor`/`__proto__` access.
// - Layer 1 is NEVER the sole containment boundary: Layers 2-6 (Worker resource limits,
//   dual-realm `node:vm` with `codeGeneration: { strings: false, wasm: false }` +
//   JSON-only bridge + frozen intrinsics, `v8.promiseHooks`, OS process isolation,
//   and zero-trust main broker) enforce hard containment independently.

import { parse as parseAcorn, type AnyNode } from "acorn";

export const MAX_WORKFLOW_SCRIPT_BYTES = 65_536;
export const MAX_WORKFLOW_ARGS_BYTES = 16_384;
export const MAX_WORKFLOW_ARGS_FIELDS = 16;
export const MAX_WORKFLOW_ARGS_ITEMS = 64;
export const MAX_WORKFLOW_ARGS_DEPTH = 8;
export const MAX_WORKFLOW_SCRIPT_CHILD_CALLS = 32;
export const MAX_WORKFLOW_SCRIPT_HOST_CALLS = 16;
export const MAX_WORKFLOW_SCRIPT_LOG_EVENTS = 64;
export const MAX_WORKFLOW_SCRIPT_LOG_CHARS = 256;
export const WORKFLOW_SCRIPT_CPU_SLICE_TIMEOUT_MS = 5_000;
export const WORKFLOW_SCRIPT_HOST_COMMAND_MAX_CHARS = 16_384;
export const WORKFLOW_SCRIPT_HOST_TIMEOUT_MS = 120_000;

export const WORKFLOW_SCRIPT_ERROR_CODES = {
  SCRIPT_TOO_LARGE: "WORKFLOW_SCRIPT_TOO_LARGE",
  SCRIPT_SYNTAX_ERROR: "WORKFLOW_SCRIPT_SYNTAX_ERROR",
  SCRIPT_AST_REJECTED: "WORKFLOW_SCRIPT_AST_REJECTED",
  ARGS_INVALID: "WORKFLOW_ARGS_INVALID",
  UNAWAITED_LAUNCH: "WORKFLOW_UNAWAITED_LAUNCH",
  HOST_FORBIDDEN_IN_ADHOC_SCRIPT: "WORKFLOW_HOST_FORBIDDEN_IN_ADHOC_SCRIPT",
  HOST_APPROVAL_REQUIRED: "WORKFLOW_HOST_APPROVAL_REQUIRED",
  HOST_DIGEST_CHANGED: "WORKFLOW_HOST_DIGEST_CHANGED",
  CPU_TIMEOUT: "WORKFLOW_SCRIPT_CPU_TIMEOUT",
} as const;

export type WorkflowScriptErrorCode =
  (typeof WORKFLOW_SCRIPT_ERROR_CODES)[keyof typeof WORKFLOW_SCRIPT_ERROR_CODES];

export class WorkflowScriptValidationError extends Error {
  readonly code: WorkflowScriptErrorCode;

  constructor(code: WorkflowScriptErrorCode, message: string) {
    super(message);
    this.name = "WorkflowScriptValidationError";
    this.code = code;
  }
}

const BANNED_IDENTIFIERS = new Set([
  "eval",
  "Function",
  "AsyncFunction",
  "GeneratorFunction",
  "AsyncGeneratorFunction",
  "WebAssembly",
  "process",
  "require",
  "module",
  "exports",
  "Buffer",
  "SharedArrayBuffer",
  "Atomics",
  "fetch",
  "global",
  "globalThis",
  "setTimeout",
  "setInterval",
  "setImmediate",
  "clearTimeout",
  "clearInterval",
  "clearImmediate",
  "queueMicrotask",
  "Proxy",
  "Reflect",
]);

const BANNED_PROPERTY_NAMES = new Set([
  "constructor",
  "__proto__",
  "__defineGetter__",
  "__defineSetter__",
  "__lookupGetter__",
  "__lookupSetter__",
  "prepareStackTrace",
]);

const AST_SKIP_KEYS = new Set(["type", "start", "end", "loc", "range", "raw"]);

export interface ValidatedWorkflowAstSummary {
  readonly byteLength: number;
  readonly usesHostCall: boolean;
  readonly usesChildCall: boolean;
}

function formatAdjustedSyntaxError(error: unknown): string {
  const rawMessage =
    error instanceof Error && typeof error.message === "string" ? error.message : String(error);
  const adjusted = rawMessage.replace(
    /\((\d+):(\d+)\)$/u,
    (_match, line: string, column: string) => `(${Math.max(1, Number(line) - 1)}:${column})`,
  );
  return `workflowScript syntax error: ${adjusted}`;
}

function rejectAst(reason: string): never {
  throw new WorkflowScriptValidationError(
    WORKFLOW_SCRIPT_ERROR_CODES.SCRIPT_AST_REJECTED,
    `workflowScript validation failed before launch: ${reason}`,
  );
}

function isPlainPropertyNameKey(
  parent: Record<string, unknown> | undefined,
  parentKey: string | undefined,
  node: Record<string, unknown>,
): boolean {
  if (!parent || !parentKey) return false;
  // Non-computed object literal property key (`{ process: 1 }` is a data key, not a global read,
  // unless it is shorthand `{ process }` which reads the identifier!).
  if (parent.type === "Property" && parentKey === "key") {
    return parent.computed !== true && parent.shorthand !== true;
  }
  // Non-computed member access property (`obj.process` is a property name; banned property names
  // like `.constructor` / `.__proto__` are checked separately on MemberExpression).
  if (parent.type === "MemberExpression" && parentKey === "property") {
    return parent.computed !== true;
  }
  // LabeledStatement / BreakStatement / ContinueStatement labels are not identifier references.
  if (
    (parent.type === "LabeledStatement" ||
      parent.type === "BreakStatement" ||
      parent.type === "ContinueStatement") &&
    parentKey === "label"
  ) {
    return true;
  }
  // MethodDefinition key (`class C { foo() {} }`) when non-computed.
  if (parent.type === "MethodDefinition" && parentKey === "key") {
    return parent.computed !== true;
  }
  void node;
  return false;
}

/**
 * Layer 1 static AST gate for sandboxed workflow scripts (ad-hoc, built-in, and `.aiden/workflows/*.mjs`).
 * Fails closed on oversized input, syntax errors, wrapper escape attempts, module/eval/Function/
 * WebAssembly/host-global references, nested async/generator functions, and prototype-chain access.
 */
export function validateWorkflowScriptAst(source: unknown): ValidatedWorkflowAstSummary {
  if (typeof source !== "string") {
    throw new WorkflowScriptValidationError(
      WORKFLOW_SCRIPT_ERROR_CODES.SCRIPT_AST_REJECTED,
      "workflowScript must be a non-empty UTF-8 JavaScript string.",
    );
  }
  if (source.includes("\0")) {
    rejectAst("NUL bytes are not allowed in workflow scripts.");
  }
  const byteLength = Buffer.byteLength(source, "utf8");
  if (byteLength === 0 || source.trim().length === 0) {
    rejectAst("workflowScript must not be empty.");
  }
  if (byteLength > MAX_WORKFLOW_SCRIPT_BYTES) {
    throw new WorkflowScriptValidationError(
      WORKFLOW_SCRIPT_ERROR_CODES.SCRIPT_TOO_LARGE,
      `workflowScript exceeds the ${MAX_WORKFLOW_SCRIPT_BYTES}-byte limit (${byteLength} bytes).`,
    );
  }

  // Always parse in strict mode inside the exact async IIFE wrapper the sandbox executes.
  const wrapped = `(async () => {\n"use strict";\n${source}\n})()`;
  let program: AnyNode;
  try {
    program = parseAcorn(wrapped, {
      ecmaVersion: "latest",
      sourceType: "script",
      allowReturnOutsideFunction: false,
      allowAwaitOutsideFunction: false,
    });
  } catch (error) {
    throw new WorkflowScriptValidationError(
      WORKFLOW_SCRIPT_ERROR_CODES.SCRIPT_SYNTAX_ERROR,
      formatAdjustedSyntaxError(error),
    );
  }

  // Verify the wrapper structure was NOT closed early by the script (e.g. `})(); evil()`).
  if (program.type !== "Program" || program.body.length !== 1) {
    rejectAst("workflowScript must be a single self-contained async body.");
  }
  const topStatement = program.body[0];
  if (
    !topStatement ||
    topStatement.type !== "ExpressionStatement" ||
    topStatement.expression.type !== "CallExpression" ||
    topStatement.expression.arguments.length !== 0 ||
    topStatement.expression.callee.type !== "ArrowFunctionExpression" ||
    topStatement.expression.callee.async !== true
  ) {
    rejectAst("workflowScript wrapper invariant violated.");
  }
  const allowedWrapper = topStatement.expression.callee;

  let usesHostCall = false;
  let usesChildCall = false;
  const runsAliases = new Set<string>(["runs"]);

  const isRunsRef = (node: Record<string, unknown> | undefined): boolean =>
    node?.type === "Identifier" && typeof node.name === "string" && runsAliases.has(node.name);

  const inspectObjectPatternOnRuns = (pattern: Record<string, unknown>): void => {
    const props = Array.isArray(pattern.properties)
      ? (pattern.properties as Array<Record<string, unknown>>)
      : [];
    for (const prop of props) {
      if (prop.type === "RestElement") {
        usesHostCall = true;
        return;
      }
      if (prop.type !== "Property") continue;
      if (prop.computed === true) {
        usesHostCall = true;
        return;
      }
      const key = prop.key as Record<string, unknown> | undefined;
      const keyName =
        key?.type === "Identifier"
          ? key.name
          : key?.type === "Literal" && typeof key.value === "string"
            ? key.value
            : undefined;
      if (keyName === "host") {
        usesHostCall = true;
      } else if (keyName === "run" || keyName === "all") {
        usesChildCall = true;
      }
    }
  };

  const walk = (
    node: unknown,
    parent: Record<string, unknown> | undefined,
    parentKey: string | undefined,
  ): void => {
    if (!node || typeof node !== "object") return;
    if (Array.isArray(node)) {
      for (const item of node) walk(item, parent, parentKey);
      return;
    }
    const rec = node as Record<string, unknown>;
    const type = rec.type;
    if (typeof type !== "string") return;

    switch (type) {
      case "ImportDeclaration":
      case "ExportNamedDeclaration":
      case "ExportDefaultDeclaration":
      case "ExportAllDeclaration":
        rejectAst("import/export declarations are not allowed in workflow scripts.");
        break;
      case "ImportExpression":
        rejectAst("dynamic import() is not allowed in workflow scripts.");
        break;
      case "MetaProperty":
        rejectAst(
          "import.meta and new.target meta-properties are not allowed in workflow scripts.",
        );
        break;
      case "WithStatement":
        rejectAst("with statements are not allowed in workflow scripts.");
        break;
      case "DebuggerStatement":
        rejectAst("debugger statements are not allowed in workflow scripts.");
        break;
      case "FunctionDeclaration":
      case "FunctionExpression":
      case "ArrowFunctionExpression":
        if (node !== allowedWrapper) {
          if (rec.async === true) {
            rejectAst(
              "nested async functions/arrows are not allowed; use top-level await or plain helpers returning runs.run(...)/Promise chains.",
            );
          }
          if (rec.generator === true) {
            rejectAst("generator functions are not allowed in workflow scripts.");
          }
        }
        break;
      case "Identifier": {
        const name = rec.name;
        if (typeof name === "string" && !isPlainPropertyNameKey(parent, parentKey, rec)) {
          if (BANNED_IDENTIFIERS.has(name)) {
            rejectAst(`reference to "${name}" is not allowed in workflow scripts.`);
          }
          if (name === "__proto__") {
            rejectAst('reference to "__proto__" is not allowed in workflow scripts.');
          }
        }
        break;
      }
      case "Property": {
        const keyNode = rec.key as Record<string, unknown> | undefined;
        if (rec.computed !== true && keyNode) {
          const propName =
            keyNode.type === "Identifier"
              ? keyNode.name
              : keyNode.type === "Literal"
                ? String(keyNode.value)
                : undefined;
          if (typeof propName === "string" && BANNED_PROPERTY_NAMES.has(propName)) {
            rejectAst(`object property "${propName}" is not allowed in workflow scripts.`);
          }
        }
        break;
      }
      case "VariableDeclarator": {
        const idNode = rec.id as Record<string, unknown> | undefined;
        const initNode = rec.init as Record<string, unknown> | undefined;
        if (isRunsRef(initNode)) {
          if (idNode?.type === "Identifier" && typeof idNode.name === "string") {
            runsAliases.add(idNode.name);
          } else if (idNode?.type === "ObjectPattern") {
            inspectObjectPatternOnRuns(idNode);
          }
        }
        break;
      }
      case "AssignmentExpression": {
        const leftNode = rec.left as Record<string, unknown> | undefined;
        const rightNode = rec.right as Record<string, unknown> | undefined;
        if (isRunsRef(rightNode)) {
          if (leftNode?.type === "Identifier" && typeof leftNode.name === "string") {
            runsAliases.add(leftNode.name);
          } else if (leftNode?.type === "ObjectPattern") {
            inspectObjectPatternOnRuns(leftNode);
          }
        }
        break;
      }
      case "MemberExpression": {
        const propNode = rec.property as Record<string, unknown> | undefined;
        const objNode = rec.object as Record<string, unknown> | undefined;
        const propName =
          rec.computed !== true && propNode?.type === "Identifier"
            ? propNode.name
            : rec.computed === true &&
                propNode?.type === "Literal" &&
                typeof propNode.value === "string"
              ? propNode.value
              : undefined;
        if (typeof propName === "string") {
          if (BANNED_PROPERTY_NAMES.has(propName)) {
            rejectAst(`property access ".${propName}" is not allowed in workflow scripts.`);
          }
          if (isRunsRef(objNode)) {
            if (propName === "host") usesHostCall = true;
            if (propName === "run" || propName === "all") usesChildCall = true;
          }
        } else if (rec.computed === true && isRunsRef(objNode)) {
          // Any non-literal computed property access on `runs` (e.g. `runs["ho" + "st"]` or `runs[k]`)
          // conservatively flags `usesHostCall` so `validate_workflow` fails closed in lockstep with Layer 6.
          usesHostCall = true;
        }
        break;
      }
      case "CallExpression": {
        const callee = rec.callee as Record<string, unknown> | undefined;
        if (callee?.type === "Identifier" && callee.name === "eval") {
          rejectAst("eval() is not allowed in workflow scripts.");
        }
        break;
      }
      default:
        break;
    }

    for (const [key, value] of Object.entries(rec)) {
      if (AST_SKIP_KEYS.has(key)) continue;
      walk(value, rec, key);
    }
  };

  walk(program, undefined, undefined);

  return {
    byteLength,
    usesHostCall,
    usesChildCall,
  };
}

function assertSafePlainJsonArgs(
  value: unknown,
  depth: number,
  fieldCounter: { count: number },
  itemCounter: { count: number },
): unknown {
  if (depth > MAX_WORKFLOW_ARGS_DEPTH) {
    throw new WorkflowScriptValidationError(
      WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
      `Workflow args exceed maximum nesting depth (${MAX_WORKFLOW_ARGS_DEPTH}).`,
    );
  }
  if (value === null || typeof value === "boolean" || typeof value === "string") {
    return value;
  }
  if (typeof value === "number") {
    if (!Number.isFinite(value)) {
      throw new WorkflowScriptValidationError(
        WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
        "Workflow args cannot contain NaN or Infinity.",
      );
    }
    return value;
  }
  if (Array.isArray(value)) {
    if (value.length > MAX_WORKFLOW_ARGS_ITEMS) {
      throw new WorkflowScriptValidationError(
        WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
        `Workflow args array exceeds maximum length (${MAX_WORKFLOW_ARGS_ITEMS}).`,
      );
    }
    const out: unknown[] = [];
    for (let i = 0; i < value.length; i += 1) {
      if (!Object.prototype.hasOwnProperty.call(value, i)) {
        throw new WorkflowScriptValidationError(
          WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
          "Workflow args arrays must be dense.",
        );
      }
      itemCounter.count += 1;
      if (itemCounter.count > MAX_WORKFLOW_ARGS_ITEMS) {
        throw new WorkflowScriptValidationError(
          WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
          `Workflow args exceed maximum total array items (${MAX_WORKFLOW_ARGS_ITEMS}).`,
        );
      }
      const desc = Object.getOwnPropertyDescriptor(value, i);
      if (!desc || "get" in desc || "set" in desc) {
        throw new WorkflowScriptValidationError(
          WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
          "Workflow args cannot use accessor getters.",
        );
      }
      out.push(assertSafePlainJsonArgs(desc.value, depth + 1, fieldCounter, itemCounter));
    }
    return Object.freeze(out);
  }
  if (typeof value === "object") {
    const proto = Object.getPrototypeOf(value);
    if (proto !== Object.prototype && proto !== null) {
      throw new WorkflowScriptValidationError(
        WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
        "Workflow args must contain only plain JSON objects.",
      );
    }
    if (Object.getOwnPropertySymbols(value).length > 0) {
      throw new WorkflowScriptValidationError(
        WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
        "Workflow args cannot contain Symbol keys.",
      );
    }
    const keys = Object.keys(value);
    if (keys.length > MAX_WORKFLOW_ARGS_FIELDS) {
      throw new WorkflowScriptValidationError(
        WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
        `Workflow args object exceeds maximum fields (${MAX_WORKFLOW_ARGS_FIELDS}).`,
      );
    }
    const out: Record<string, unknown> = Object.create(null);
    for (const key of keys) {
      if (key === "__proto__" || key === "constructor" || key === "prototype") {
        throw new WorkflowScriptValidationError(
          WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
          `Workflow args cannot use reserved key "${key}".`,
        );
      }
      fieldCounter.count += 1;
      if (fieldCounter.count > MAX_WORKFLOW_ARGS_FIELDS * 4) {
        throw new WorkflowScriptValidationError(
          WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
          "Workflow args contain too many total object fields.",
        );
      }
      const desc = Object.getOwnPropertyDescriptor(value, key);
      if (!desc || "get" in desc || "set" in desc) {
        throw new WorkflowScriptValidationError(
          WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
          "Workflow args cannot use accessor getters.",
        );
      }
      out[key] = assertSafePlainJsonArgs(desc.value, depth + 1, fieldCounter, itemCounter);
    }
    return Object.freeze(out);
  }
  throw new WorkflowScriptValidationError(
    WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
    `Workflow args contain unsupported value type "${typeof value}".`,
  );
}

/**
 * Validate and deep-freeze plain JSON workflow `args`:
 * - Must be a plain object (or omitted -> `{}`).
 * - <= 16 KiB UTF-8 canonical JSON, <= 16 fields per object, <= 64 total array items, depth <= 8.
 * - Rejects getters, symbols, non-plain prototypes, NaN/Infinity, and reserved prototype keys.
 */
export function validateAndFreezeWorkflowArgs(raw: unknown): Readonly<Record<string, unknown>> {
  if (raw === undefined) {
    return Object.freeze({});
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new WorkflowScriptValidationError(
      WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
      "Workflow args must be a plain JSON object.",
    );
  }
  const cloned = assertSafePlainJsonArgs(raw, 0, { count: 0 }, { count: 0 }) as Readonly<
    Record<string, unknown>
  >;
  const serialized = JSON.stringify(cloned);
  if (typeof serialized !== "string") {
    throw new WorkflowScriptValidationError(
      WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
      "Workflow args must be JSON-serializable.",
    );
  }
  const bytes = Buffer.byteLength(serialized, "utf8");
  if (bytes > MAX_WORKFLOW_ARGS_BYTES) {
    throw new WorkflowScriptValidationError(
      WORKFLOW_SCRIPT_ERROR_CODES.ARGS_INVALID,
      `Workflow args exceed the ${MAX_WORKFLOW_ARGS_BYTES}-byte limit (${bytes} bytes).`,
    );
  }
  return cloned;
}
