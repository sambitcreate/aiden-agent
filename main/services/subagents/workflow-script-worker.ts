// Electron 43 Fuse-Safe & Node 22 `--permission`-Safe Workflow Script Host + Sandbox Worker
// (Track D, Slice D2, Layers 2-5).
//
// Bundled into a single self-contained CJS file (`build/main/workflow-script-host.cjs` on
// Desktop inside `app.asar`, and `dist/app/workflow-script-host.cjs` on CLI):
// - When `isMainThread === true`: acts as the OS-isolated host process talking to the main
//   broker via Electron `process.parentPort` (UtilityProcess) or Node IPC (`process.send`),
//   spawns `new Worker(__filename, { resourceLimits, env: {} })`, and enforces hard kill via
//   `worker.terminate()` on abort/timeout.
// - When `!isMainThread`: executes the 6-layer sandbox (Layer 1 Acorn AST gate re-check,
//   Layer 2 Worker memory/stack limits, Layer 3 dual `node:vm` realms with
//   `codeGeneration: { strings: false, wasm: false }` + JSON-only primitive bridge + frozen
//   guest intrinsics + locked worker `Function.prototype.constructor` & `Error.prepareStackTrace`,
//   Layer 4 `v8.promiseHooks` unawaited-launch guard (`WORKFLOW_UNAWAITED_LAUNCH`), Layer 5
//   5s VM CPU slice timeout + call/log/args caps).

import { isMainThread, parentPort, Worker } from "node:worker_threads";
import * as vm from "node:vm";
import * as v8 from "node:v8";
import {
  MAX_WORKFLOW_SCRIPT_CHILD_CALLS,
  MAX_WORKFLOW_SCRIPT_HOST_CALLS,
  MAX_WORKFLOW_SCRIPT_LOG_CHARS,
  MAX_WORKFLOW_SCRIPT_LOG_EVENTS,
  validateAndFreezeWorkflowArgs,
  validateWorkflowScriptAst,
  WORKFLOW_SCRIPT_CPU_SLICE_TIMEOUT_MS,
  WORKFLOW_SCRIPT_ERROR_CODES,
  WorkflowScriptValidationError,
} from "./workflow-script-ast.js";

export interface WorkflowScriptStartFrame {
  readonly type: "start";
  readonly script: string;
  readonly args?: Record<string, unknown>;
  readonly allowHost: boolean;
  readonly maxChildCalls?: number;
  readonly maxHostCalls?: number;
  readonly cpuTimeoutMs?: number;
}

export interface WorkflowScriptResponseFrame {
  readonly type: "response";
  readonly callId: number;
  readonly ok: boolean;
  readonly value?: unknown;
  readonly error?: string;
  readonly errorCode?: string;
}

export interface WorkflowScriptAbortFrame {
  readonly type: "abort";
  readonly reason?: string;
}

export type WorkflowScriptHostInboundFrame =
  | WorkflowScriptStartFrame
  | WorkflowScriptResponseFrame
  | WorkflowScriptAbortFrame;

export type WorkflowScriptHostOutboundFrame =
  | { readonly type: "ready"; readonly launchToken: string }
  | {
      readonly type: "run";
      readonly callId: number;
      readonly key: string;
      readonly params: unknown;
    }
  | {
      readonly type: "host";
      readonly callId: number;
      readonly key: string;
      readonly params: unknown;
    }
  | {
      readonly type: "log";
      readonly level: "log" | "warn" | "error" | "emit";
      readonly message: string;
    }
  | { readonly type: "complete"; readonly value: unknown }
  | {
      readonly type: "error";
      readonly error: string;
      readonly errorKind:
        | "validation"
        | "script"
        | "timeout"
        | "unawaited-launch"
        | "serialization";
      readonly errorCode?: string;
    };

const VM_CONTEXT_OPTIONS: vm.CreateContextOptions = {
  codeGeneration: { strings: false, wasm: false },
};

const LOCK_REALM_PREFIX_SOURCE = `
"use strict";
(function () {
  const lockProp = (obj, key, value) => {
    try {
      const desc = Object.getOwnPropertyDescriptor(obj, key);
      if (desc && desc.configurable === false) return;
      Object.defineProperty(obj, key, {
        value,
        writable: false,
        enumerable: false,
        configurable: false,
      });
    } catch {}
  };
  lockProp(Error, "prepareStackTrace", undefined);
  const refuseCtor = function Function() {
    throw new TypeError("Code generation is disabled in workflow scripts.");
  };
  for (const proto of [
    Function.prototype,
    Object.getPrototypeOf(async function () {}),
    Object.getPrototypeOf(function* () {}),
    Object.getPrototypeOf(async function* () {}),
  ]) {
    lockProp(proto, "constructor", refuseCtor);
  }
  for (const name of [
    "WebAssembly",
    "SharedArrayBuffer",
    "Atomics",
    "fetch",
    "process",
    "require",
    "Buffer",
    "setTimeout",
    "setInterval",
    "setImmediate",
    "clearTimeout",
    "clearInterval",
    "clearImmediate",
    "queueMicrotask",
  ]) {
    try {
      delete globalThis[name];
    } catch {}
    try {
      lockProp(globalThis, name, undefined);
    } catch {}
  }
})();
`;

const FREEZE_GUEST_INTRINSICS_SOURCE = `
"use strict";
(function () {
  const refuseCtor = function Function() {
    throw new TypeError("Code generation is disabled in workflow scripts.");
  };
  const fnProtos = [
    Function.prototype,
    Object.getPrototypeOf(async function () {}),
    Object.getPrototypeOf(function* () {}),
    Object.getPrototypeOf(async function* () {}),
  ];
  for (const proto of fnProtos) {
    try {
      const desc = Object.getOwnPropertyDescriptor(proto, "constructor");
      if (!desc || desc.configurable !== false) {
        Object.defineProperty(proto, "constructor", {
          value: refuseCtor,
          writable: false,
          enumerable: false,
          configurable: false,
        });
      }
    } catch {}
  }
  const targets = [
    Object,
    Object.prototype,
    Array,
    Array.prototype,
    Promise,
    Promise.prototype,
    Function,
    Function.prototype,
    Error,
    Error.prototype,
    TypeError,
    TypeError.prototype,
    RangeError,
    RangeError.prototype,
    SyntaxError,
    SyntaxError.prototype,
    JSON,
    Math,
    String.prototype,
    Number.prototype,
    Boolean.prototype,
    RegExp.prototype,
    Date.prototype,
    Map.prototype,
    Set.prototype,
  ];
  for (const target of targets) {
    try {
      Object.freeze(target);
    } catch {}
  }
})();
`;

/**
 * Runtime realm factory compiled INSIDE `runtimeContext` (never executed in the worker realm).
 * Communicates with the worker thread strictly through `bridge` using ONLY primitive
 * strings/numbers/booleans, and creates all script-visible Promises/Objects/Errors inside
 * `scriptRealm` so zero worker-realm prototypes ever cross into `scriptContext`.
 */
const RUNTIME_REALM_SOURCE = `
(function createWorkflowRuntime(bridge, scriptRealm, configJson) {
  "use strict";
  const config = JSON.parse(configJson);
  const allowHost = config.allowHost === true;
  const maxChildCalls = Number(config.maxChildCalls) || 32;
  const maxHostCalls = Number(config.maxHostCalls) || 16;
  const maxLogEvents = Number(config.maxLogEvents) || 64;
  const maxLogChars = Number(config.maxLogChars) || 256;

  const keyPattern = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
  const pending = new Map(); // callId -> { resolve, reject, key, kind }
  const launched = new Map(); // callId -> { key, kind, settled, observed }
  const promiseToCallIds = new WeakMap();
  const promiseParents = new WeakMap();
  const activePromises = [];
  let nextCallId = 0;
  let childCallCount = 0;
  let hostCallCount = 0;
  let logEventCount = 0;
  let topLevelPromise = null;
  let finished = false;

  function postMessageObj(obj) {
    const nullProtoEnvelope = Object.assign(Object.create(null), obj);
    let serialized;
    try {
      serialized = JSON.stringify(nullProtoEnvelope);
    } catch {
      throw scriptRealm.makeError("Workflow runtime failed to serialize message.");
    }
    let ok = false;
    try {
      ok = bridge.post(serialized) === true;
    } catch {}
    if (!ok) {
      throw scriptRealm.makeError("Workflow runtime could not post message to host.");
    }
  }

  function formatBoundedArg(value, depth) {
    if (depth > 3) return "[...]";
    if (value === null) return "null";
    if (value === undefined) return "undefined";
    const t = typeof value;
    if (t === "string") return value;
    if (t === "number" || t === "boolean") return String(value);
    if (t === "bigint") return String(value) + "n";
    if (t === "symbol") return "[Symbol]";
    if (t === "function") return "[Function]";
    try {
      const json = JSON.stringify(value);
      if (typeof json === "string") return json;
    } catch {}
    return "[Object]";
  }

  function sendLog(level, parts) {
    if (logEventCount >= maxLogEvents) return;
    logEventCount += 1;
    const raw = parts.map((p) => formatBoundedArg(p, 0)).join(" ");
    const truncated = raw.length > maxLogChars ? raw.slice(0, maxLogChars) : raw;
    postMessageObj({ type: "log", level, message: truncated });
  }

  function markObserved(callIds) {
    if (!callIds) return;
    for (const id of callIds) {
      const entry = launched.get(id);
      if (entry) entry.observed = true;
    }
  }

  function registerPromiseCallIds(promise, callIds) {
    if (!promise || (typeof promise !== "object" && typeof promise !== "function")) return;
    const existing = promiseToCallIds.get(promise);
    if (existing) {
      for (const id of callIds) existing.add(id);
    } else {
      promiseToCallIds.set(promise, new Set(callIds));
    }
  }

  function createGuestPromiseForCall(callId, key, kind) {
    const deferred = scriptRealm.createDeferred();
    pending.set(callId, {
      resolve: deferred.resolve,
      reject: deferred.reject,
      key,
      kind,
    });
    launched.set(callId, { key, kind, settled: false, observed: false });

    const originalPromise = deferred.promise;
    const callIds = new Set([callId]);
    registerPromiseCallIds(originalPromise, callIds);

    // Wrap .then/.catch/.finally on this instance so any observation marks the launch awaited.
    const markAndWrap = (origThen, origCatch, origFinally) => {
      const wrapPromise = (p) => {
        registerPromiseCallIds(p, callIds);
        return p;
      };
      try {
        Object.defineProperty(originalPromise, "then", {
          value: scriptRealm.wrapFunction(function then(onFulfilled, onRejected) {
            markObserved(callIds);
            return wrapPromise(origThen.call(originalPromise, onFulfilled, onRejected));
          }),
          configurable: false,
          writable: false,
        });
        Object.defineProperty(originalPromise, "catch", {
          value: scriptRealm.wrapFunction(function catchFn(onRejected) {
            markObserved(callIds);
            return wrapPromise(origCatch.call(originalPromise, onRejected));
          }),
          configurable: false,
          writable: false,
        });
        Object.defineProperty(originalPromise, "finally", {
          value: scriptRealm.wrapFunction(function finallyFn(onFinally) {
            markObserved(callIds);
            return wrapPromise(origFinally.call(originalPromise, onFinally));
          }),
          configurable: false,
          writable: false,
        });
      } catch {}
    };
    markAndWrap(
      scriptRealm.promiseProtoThen,
      scriptRealm.promiseProtoCatch,
      scriptRealm.promiseProtoFinally,
    );
    return originalPromise;
  }

  function validateKey(key, kind) {
    if (typeof key !== "string" || !keyPattern.test(key)) {
      throw scriptRealm.makeError("Invalid workflow " + kind + " key: expected 1-64 safe identifier chars.");
    }
  }

  function cloneJsonParams(params, kind) {
    if (!params || typeof params !== "object" || Array.isArray(params)) {
      throw scriptRealm.makeError("runs." + kind + " params must be a plain JSON object.");
    }
    let json;
    try {
      json = JSON.stringify(params);
    } catch {
      throw scriptRealm.makeError("runs." + kind + " params must be JSON-serializable.");
    }
    if (typeof json !== "string" || bridge.byteLength(json) > 65536) {
      throw scriptRealm.makeError("runs." + kind + " params exceed 64 KiB.");
    }
    return JSON.parse(json);
  }

  function runsRun(key, params) {
    validateKey(key, "run");
    if (childCallCount >= maxChildCalls) {
      throw scriptRealm.makeError(
        "Workflow exceeded maximum child calls (" + maxChildCalls + ").",
      );
    }
    const safeParams = cloneJsonParams(params, "run");
    childCallCount += 1;
    const callId = ++nextCallId;
    const promise = createGuestPromiseForCall(callId, key, "run");
    postMessageObj({ type: "run", callId, key, params: safeParams });
    return promise;
  }

  function runsHost(key, params) {
    validateKey(key, "host");
    if (!allowHost) {
      const err = scriptRealm.makeError(
        "WORKFLOW_HOST_FORBIDDEN_IN_ADHOC_SCRIPT: runs.host is forbidden in ad-hoc workflow scripts.",
      );
      try {
        err.code = "WORKFLOW_HOST_FORBIDDEN_IN_ADHOC_SCRIPT";
      } catch {}
      return scriptRealm.rejectPromise(err);
    }
    if (hostCallCount >= maxHostCalls) {
      throw scriptRealm.makeError(
        "Workflow exceeded maximum host calls (" + maxHostCalls + ").",
      );
    }
    const safeParams = cloneJsonParams(params, "host");
    hostCallCount += 1;
    const callId = ++nextCallId;
    const promise = createGuestPromiseForCall(callId, key, "host");
    postMessageObj({ type: "host", callId, key, params: safeParams });
    return promise;
  }

  function runsAll(entries) {
    if (!Array.isArray(entries)) {
      throw scriptRealm.makeError("runs.all expects an array of run descriptors or promises.");
    }
    const promises = [];
    for (let i = 0; i < entries.length; i += 1) {
      const item = entries[i];
      if (item && typeof item === "object" && typeof item.then === "function") {
        const ids = promiseToCallIds.get(item);
        if (ids) markObserved(ids);
        promises.push(item);
      } else if (item && typeof item === "object") {
        const key = typeof item.key === "string" ? item.key : "item-" + i;
        const copy = Object.create(null);
        for (const k of Object.keys(item)) {
          if (k !== "key") copy[k] = item[k];
        }
        promises.push(runsRun(key, copy));
      } else {
        throw scriptRealm.makeError("runs.all entries must be run descriptors or promises.");
      }
    }
    return scriptRealm.promiseAll(promises);
  }

  // Wrap EVERY guest-callable API function inside scriptContext's own realm so
  // Object.getPrototypeOf(runs.run) resolves to scriptContext's frozen Function.prototype
  // and NEVER exposes runtimeContext's prototypes (#253-1).
  const scriptRuns = scriptRealm.makeFrozenNullProto({
    run: scriptRealm.wrapFunction(runsRun),
    all: scriptRealm.wrapFunction(runsAll),
    host: scriptRealm.wrapFunction(runsHost),
  });
  const scriptConsole = scriptRealm.makeFrozenNullProto({
    log: scriptRealm.wrapFunction(function log() {
      sendLog("log", Array.prototype.slice.call(arguments));
    }),
    warn: scriptRealm.wrapFunction(function warn() {
      sendLog("warn", Array.prototype.slice.call(arguments));
    }),
    error: scriptRealm.wrapFunction(function error() {
      sendLog("error", Array.prototype.slice.call(arguments));
    }),
  });
  const scriptEmit = scriptRealm.wrapFunction(function emit(name, payload) {
    const label = typeof name === "string" ? name : String(name);
    if (payload === undefined) {
      sendLog("emit", [label]);
    } else {
      sendLog("emit", [label, payload]);
    }
  });

  function collectUnawaitedCalls() {
    const leaked = [];
    for (const [id, entry] of launched.entries()) {
      if (!entry.settled || !entry.observed) {
        leaked.push(entry.kind + ":" + entry.key + "#" + id);
      }
    }
    return leaked;
  }

  function finishWithError(errorKind, errorCode, message) {
    if (finished) return;
    finished = true;
    try {
      bridge.stopPromiseHooks();
    } catch {}
    postMessageObj({
      type: "error",
      errorKind,
      ...(errorCode ? { errorCode } : {}),
      error: String(message),
    });
  }

  function finishWithSuccess(value) {
    if (finished) return;
    const leaked = collectUnawaitedCalls();
    if (leaked.length > 0) {
      finishWithError(
        "unawaited-launch",
        "WORKFLOW_UNAWAITED_LAUNCH",
        "WORKFLOW_UNAWAITED_LAUNCH: workflow settled with unawaited or unsettled run(s): " +
          leaked.join(", "),
      );
      return;
    }
    let normalized;
    try {
      const json = JSON.stringify(value === undefined ? null : value);
      if (typeof json !== "string") {
        throw new Error("Workflow return value must be JSON-serializable.");
      }
      if (bridge.byteLength(json) > 65536) {
        throw new Error("Workflow return value exceeds 64 KiB.");
      }
      normalized = JSON.parse(json);
    } catch (err) {
      finishWithError(
        "serialization",
        undefined,
        err && typeof err.message === "string" ? err.message : "Return value is not JSON-serializable.",
      );
      return;
    }
    finished = true;
    try {
      bridge.stopPromiseHooks();
    } catch {}
    postMessageObj({ type: "complete", value: normalized });
  }

  function attachTopLevel(threw, result) {
    if (threw) {
      const leaked = collectUnawaitedCalls();
      if (leaked.length > 0) {
        finishWithError(
          "unawaited-launch",
          "WORKFLOW_UNAWAITED_LAUNCH",
          "WORKFLOW_UNAWAITED_LAUNCH: workflow threw with unawaited run(s): " + leaked.join(", "),
        );
        return;
      }
      const msg =
        result && typeof result.message === "string" ? result.message : String(result);
      const code =
        result && typeof result.code === "string" ? result.code : undefined;
      finishWithError("script", code, msg);
      return;
    }
    topLevelPromise = result;
    const topIds = promiseToCallIds.get(result);
    if (topIds) markObserved(topIds);
    const settled = scriptRealm.promiseResolve(result);
    scriptRealm.promiseProtoThen.call(
      settled,
      (val) => finishWithSuccess(val),
      (err) => {
        const leaked = collectUnawaitedCalls();
        if (leaked.length > 0) {
          finishWithError(
            "unawaited-launch",
            "WORKFLOW_UNAWAITED_LAUNCH",
            "WORKFLOW_UNAWAITED_LAUNCH: workflow rejected with unawaited run(s): " +
              leaked.join(", "),
          );
          return;
        }
        const msg = err && typeof err.message === "string" ? err.message : String(err);
        const code = err && typeof err.code === "string" ? err.code : undefined;
        finishWithError("script", code, msg);
      },
    );
  }

  function deliver(jsonPayload) {
    if (finished) return;
    const msg = JSON.parse(jsonPayload);
    const entry = pending.get(msg.callId);
    if (!entry) return;
    pending.delete(msg.callId);
    const launchRecord = launched.get(msg.callId);
    if (launchRecord) launchRecord.settled = true;
    if (msg.ok) {
      const guestValue = scriptRealm.parseJson(JSON.stringify(msg.value === undefined ? null : msg.value));
      entry.resolve(guestValue);
    } else {
      const err = scriptRealm.makeError(msg.error || "Workflow host call failed.");
      if (typeof msg.errorCode === "string") {
        try {
          err.code = msg.errorCode;
        } catch {}
      }
      entry.reject(err);
    }
  }

  function hookInit(promise, parent) {
    if (parent && (typeof parent === "object" || typeof parent === "function")) {
      promiseParents.set(promise, parent);
      const parentIds = promiseToCallIds.get(parent);
      if (parentIds) {
        registerPromiseCallIds(promise, parentIds);
        if (parent === topLevelPromise) markObserved(parentIds);
      }
    }
  }

  function hookBefore(promise) {
    activePromises.push(promise);
    const ids = promiseToCallIds.get(promise);
    if (ids) markObserved(ids);
  }

  function hookAfter() {
    activePromises.pop();
  }

  return Object.freeze({
    __proto__: null,
    runs: scriptRuns,
    console: scriptConsole,
    emit: scriptEmit,
    attachTopLevel,
    deliver,
    hookInit,
    hookBefore,
    hookAfter,
    reportError: (kind, code, message) => finishWithError(kind, code, message),
  });
})
`;

const SCRIPT_REALM_HELPER_SOURCE = `
"use strict";
(function () {
  const promiseProtoThen = Promise.prototype.then;
  const promiseProtoCatch = Promise.prototype.catch;
  const promiseProtoFinally = Promise.prototype.finally;
  const promiseResolve = (v) => Promise.resolve(v);
  const promiseAll = (arr) => Promise.all(arr);
  const rejectPromise = (err) => Promise.reject(err);
  const makeError = (msg) => new Error(String(msg));
  const parseJson = (str) => JSON.parse(str);
  const createDeferred = () => {
    let resolve;
    let reject;
    const promise = new Promise((res, rej) => {
      resolve = res;
      reject = rej;
    });
    return { promise, resolve, reject };
  };
  const makeFrozenNullProto = (props) => {
    const obj = Object.create(null);
    for (const k of Object.keys(props)) obj[k] = props[k];
    return Object.freeze(obj);
  };
  const deepFreeze = (val) => {
    if (val === null || typeof val !== "object" || Object.isFrozen(val)) return val;
    for (const key of Object.keys(val)) deepFreeze(val[key]);
    return Object.freeze(val);
  };
  const wrapFunction = (fn) =>
    Object.freeze(function wrapped() {
      return fn.apply(undefined, arguments);
    });
  return Object.freeze({
    __proto__: null,
    promiseProtoThen,
    promiseProtoCatch,
    promiseProtoFinally,
    promiseResolve,
    promiseAll,
    rejectPromise,
    makeError,
    parseJson,
    createDeferred,
    makeFrozenNullProto,
    deepFreeze,
    wrapFunction,
  });
})()
`;

function lockWorkerRealm(): void {
  const refuse = function Function() {
    throw new TypeError("Code generation is disabled in workflow worker.");
  };
  const protos: unknown[] = [
    Function.prototype,
    Object.getPrototypeOf(async function () {}),
    Object.getPrototypeOf(function* () {}),
    Object.getPrototypeOf(async function* () {}),
  ];
  const lockProp = (target: object, key: string, value: unknown) => {
    try {
      const desc = Object.getOwnPropertyDescriptor(target, key);
      if (desc && desc.configurable === false) return;
      Object.defineProperty(target, key, {
        value,
        writable: false,
        enumerable: false,
        configurable: false,
      });
    } catch {
      // Already frozen/non-configurable.
    }
  };
  for (const proto of protos) {
    if (proto && typeof proto === "object") {
      lockProp(proto, "constructor", refuse);
    }
  }
  lockProp(Error, "prepareStackTrace", undefined);
}

function createSafePromiseHook(callbacks: {
  init?: (promise: Promise<unknown>, parent: Promise<unknown>) => void;
  before?: (promise: Promise<unknown>) => void;
  after?: (promise: Promise<unknown>) => void;
}): () => void {
  if (!v8.promiseHooks || typeof v8.promiseHooks.createHook !== "function") {
    return () => {};
  }
  try {
    return v8.promiseHooks.createHook(callbacks) as () => void;
  } catch {
    return () => {};
  }
}

function isVmTimeoutError(error: unknown): boolean {
  if (!error || typeof error !== "object") return false;
  const code = (error as { code?: unknown }).code;
  if (code === "ERR_SCRIPT_EXECUTION_TIMEOUT") return true;
  const msg = (error as { message?: unknown }).message;
  return typeof msg === "string" && /Script execution timed out/iu.test(msg);
}

interface CompiledRuntimeHandle {
  readonly runs: unknown;
  readonly console: unknown;
  readonly emit: unknown;
  attachTopLevel(threw: boolean, result: unknown): void;
  deliver(jsonPayload: string): void;
  hookInit(promise: Promise<unknown>, parent: Promise<unknown>): void;
  hookBefore(promise: Promise<unknown>): void;
  hookAfter(promise: Promise<unknown>): void;
  reportError(kind: string, code: string | undefined, message: string): void;
}

function runSandboxWorker(): void {
  if (!parentPort) {
    throw new Error("Workflow sandbox worker requires parentPort.");
  }
  const port = parentPort;
  let activeRuntime: CompiledRuntimeHandle | undefined;
  let activeRuntimeContext: vm.Context | undefined;
  let activeCpuTimeoutMs = WORKFLOW_SCRIPT_CPU_SLICE_TIMEOUT_MS;
  let stopPromiseHook: (() => void) | undefined;
  let started = false;

  const postToHost = (frame: WorkflowScriptHostOutboundFrame) => {
    try {
      port.postMessage(frame);
    } catch {
      // Port already closed during termination.
    }
  };

  // Primitive-only bridge: NEVER accepts or returns host-realm objects, functions, or errors.
  const bridge = Object.freeze({
    __proto__: null,
    post(json: unknown): boolean {
      if (typeof json !== "string") return false;
      try {
        const parsed = JSON.parse(json) as WorkflowScriptHostOutboundFrame;
        port.postMessage(parsed);
        return true;
      } catch {
        return false;
      }
    },
    byteLength(value: unknown): number {
      return typeof value === "string" ? Buffer.byteLength(value, "utf8") : -1;
    },
    stopPromiseHooks(): boolean {
      const stop = stopPromiseHook;
      stopPromiseHook = undefined;
      try {
        stop?.();
        return true;
      } catch {
        return false;
      }
    },
  });

  process.on("unhandledRejection", (reason) => {
    const message =
      reason instanceof Error
        ? reason.message
        : typeof reason === "string"
          ? reason
          : "Unhandled workflow rejection.";
    postToHost({
      type: "error",
      errorKind: "script",
      error: message,
    });
  });

  port.on("message", (rawMessage: unknown) => {
    if (!rawMessage || typeof rawMessage !== "object") return;
    const message = rawMessage as WorkflowScriptHostInboundFrame;

    if (message.type === "response") {
      if (!activeRuntime || !activeRuntimeContext || typeof message.callId !== "number") return;
      const encoded = JSON.stringify({
        callId: message.callId,
        ok: Boolean(message.ok),
        ...(message.ok ? { value: message.value ?? null } : {}),
        ...(typeof message.error === "string" ? { error: message.error } : {}),
        ...(typeof message.errorCode === "string" ? { errorCode: message.errorCode } : {}),
      });
      try {
        // Resume script continuation inside a bounded VM CPU slice timeout so post-await
        // `while (true) {}` loops are broken cleanly too.
        (activeRuntimeContext as Record<string, unknown>).__aidenPendingDelivery = encoded;
        vm.runInContext(
          "__aidenRuntime.deliver(__aidenPendingDelivery); __aidenPendingDelivery = undefined;",
          activeRuntimeContext,
          { timeout: activeCpuTimeoutMs, breakOnSigint: true },
        );
      } catch (error) {
        stopPromiseHook?.();
        stopPromiseHook = undefined;
        postToHost({
          type: "error",
          errorKind: isVmTimeoutError(error) ? "timeout" : "script",
          ...(isVmTimeoutError(error)
            ? { errorCode: WORKFLOW_SCRIPT_ERROR_CODES.CPU_TIMEOUT }
            : {}),
          error: isVmTimeoutError(error)
            ? `Workflow script exceeded the ${activeCpuTimeoutMs}ms CPU slice timeout.`
            : error instanceof Error
              ? error.message
              : String(error),
        });
      }
      return;
    }

    if (message.type !== "start" || started) return;
    started = true;
    activeCpuTimeoutMs =
      typeof message.cpuTimeoutMs === "number" &&
      Number.isFinite(message.cpuTimeoutMs) &&
      message.cpuTimeoutMs >= 50 &&
      message.cpuTimeoutMs <= 30_000
        ? Math.floor(message.cpuTimeoutMs)
        : WORKFLOW_SCRIPT_CPU_SLICE_TIMEOUT_MS;

    // Layer 1 defense-in-depth re-validation inside worker before compiling anything.
    let frozenArgs: Readonly<Record<string, unknown>>;
    try {
      validateWorkflowScriptAst(message.script);
      frozenArgs = validateAndFreezeWorkflowArgs(message.args);
    } catch (error) {
      postToHost({
        type: "error",
        errorKind: "validation",
        ...(error instanceof WorkflowScriptValidationError ? { errorCode: error.code } : {}),
        error: error instanceof Error ? error.message : String(error),
      });
      return;
    }

    // Layer 3: dual null-prototype `node:vm` realms with codeGeneration disabled.
    const runtimeContext = vm.createContext(Object.create(null), VM_CONTEXT_OPTIONS);
    const scriptContext = vm.createContext(Object.create(null), VM_CONTEXT_OPTIONS);

    vm.runInContext(LOCK_REALM_PREFIX_SOURCE, runtimeContext, { timeout: 1_000 });
    vm.runInContext(LOCK_REALM_PREFIX_SOURCE, scriptContext, { timeout: 1_000 });

    const scriptRealmHelpers = vm.runInContext(SCRIPT_REALM_HELPER_SOURCE, scriptContext, {
      timeout: 1_000,
    });
    const runtimeFactory = new vm.Script(RUNTIME_REALM_SOURCE, {
      filename: "aiden-workflow-runtime.js",
    }).runInContext(runtimeContext, { timeout: 1_000 }) as (
      bridgeArg: unknown,
      realmArg: unknown,
      configJson: string,
    ) => CompiledRuntimeHandle;

    const runtimeConfig = JSON.stringify({
      allowHost: message.allowHost === true,
      maxChildCalls: Math.min(
        MAX_WORKFLOW_SCRIPT_CHILD_CALLS,
        Math.max(1, Math.floor(message.maxChildCalls ?? MAX_WORKFLOW_SCRIPT_CHILD_CALLS)),
      ),
      maxHostCalls: Math.min(
        MAX_WORKFLOW_SCRIPT_HOST_CALLS,
        Math.max(0, Math.floor(message.maxHostCalls ?? MAX_WORKFLOW_SCRIPT_HOST_CALLS)),
      ),
      maxLogEvents: MAX_WORKFLOW_SCRIPT_LOG_EVENTS,
      maxLogChars: MAX_WORKFLOW_SCRIPT_LOG_CHARS,
    });

    const runtimeHandle = runtimeFactory(bridge, scriptRealmHelpers, runtimeConfig);
    activeRuntime = runtimeHandle;
    activeRuntimeContext = runtimeContext;
    (runtimeContext as Record<string, unknown>).__aidenRuntime = runtimeHandle;

    // Install frozen guest API + guest-realm JSON-parsed & deep-frozen args onto scriptContext.
    const guestArgs = scriptRealmHelpers.deepFreeze(
      scriptRealmHelpers.parseJson(JSON.stringify(frozenArgs)),
    );
    Object.defineProperties(scriptContext, {
      runs: { value: runtimeHandle.runs, writable: false, enumerable: true, configurable: false },
      console: {
        value: runtimeHandle.console,
        writable: false,
        enumerable: true,
        configurable: false,
      },
      emit: { value: runtimeHandle.emit, writable: false, enumerable: true, configurable: false },
      args: { value: guestArgs, writable: false, enumerable: true, configurable: false },
    });

    // Freeze BOTH runtimeContext AND scriptContext intrinsics BEFORE running any guest code (#253-1).
    vm.runInContext(FREEZE_GUEST_INTRINSICS_SOURCE, runtimeContext, { timeout: 1_000 });
    vm.runInContext(FREEZE_GUEST_INTRINSICS_SOURCE, scriptContext, { timeout: 1_000 });

    let compiled: vm.Script;
    try {
      compiled = new vm.Script(`(async () => {\n"use strict";\n${message.script}\n})()`, {
        filename: "workflow-script.js",
        lineOffset: -2,
      });
    } catch (error) {
      postToHost({
        type: "error",
        errorKind: "validation",
        errorCode: WORKFLOW_SCRIPT_ERROR_CODES.SCRIPT_SYNTAX_ERROR,
        error: error instanceof Error ? error.message : String(error),
      });
      return;
    }

    // Layer 4: promiseHooks tracking for unawaited-launch detection.
    stopPromiseHook = createSafePromiseHook({
      init: (p, parent) => {
        try {
          runtimeHandle.hookInit(p, parent);
        } catch {
          // Ignore promise hook tracking errors from terminated realms.
        }
      },
      before: (p) => {
        try {
          runtimeHandle.hookBefore(p);
        } catch {
          // Ignore promise hook tracking errors from terminated realms.
        }
      },
      after: (p) => {
        try {
          runtimeHandle.hookAfter(p);
        } catch {
          // Ignore promise hook tracking errors from terminated realms.
        }
      },
    });

    // Lock worker realm AFTER all setup and BEFORE any guest code runs.
    lockWorkerRealm();

    let result: unknown;
    let threw = false;
    try {
      result = compiled.runInContext(scriptContext, {
        timeout: activeCpuTimeoutMs,
        breakOnSigint: true,
      });
    } catch (error) {
      if (isVmTimeoutError(error)) {
        stopPromiseHook?.();
        stopPromiseHook = undefined;
        postToHost({
          type: "error",
          errorKind: "timeout",
          errorCode: WORKFLOW_SCRIPT_ERROR_CODES.CPU_TIMEOUT,
          error: `Workflow script exceeded the ${activeCpuTimeoutMs}ms CPU slice timeout.`,
        });
        return;
      }
      threw = true;
      result = error;
    }

    try {
      runtimeHandle.attachTopLevel(threw, result);
    } catch (error) {
      stopPromiseHook?.();
      stopPromiseHook = undefined;
      postToHost({
        type: "error",
        errorKind: "script",
        error: error instanceof Error ? error.message : String(error),
      });
    }
  });
}

interface ElectronParentPortLike {
  on(event: "message", listener: (event: { data: unknown }) => void): void;
  postMessage(message: unknown): void;
  start?(): void;
}

function runHostProcessMainThread(): void {
  const electronPort = (process as unknown as { parentPort?: ElectronParentPortLike }).parentPort;
  const launchArg = process.argv.find((arg) => arg.startsWith("--aiden-workflow-launch="));
  const launchToken = launchArg ? launchArg.slice("--aiden-workflow-launch=".length) : "";

  const sendToParent = (frame: WorkflowScriptHostOutboundFrame): void => {
    try {
      if (electronPort) {
        electronPort.postMessage(frame);
      } else if (typeof process.send === "function") {
        process.send(frame);
      }
    } catch {
      // Parent channel already closed.
    }
  };

  let activeWorker: Worker | undefined;
  let terminating = false;

  const terminateWorkerAndExit = async (exitCode: number) => {
    if (terminating) return;
    terminating = true;
    const worker = activeWorker;
    activeWorker = undefined;
    if (worker) {
      await worker.terminate().catch(() => undefined);
    }
    process.exit(exitCode);
  };

  const handleParentMessage = (raw: unknown) => {
    if (!raw || typeof raw !== "object") return;
    const frame = raw as WorkflowScriptHostInboundFrame;
    if (frame.type === "abort") {
      void terminateWorkerAndExit(0);
      return;
    }
    if (frame.type === "response") {
      activeWorker?.postMessage(frame);
      return;
    }
    if (frame.type !== "start" || activeWorker || terminating) return;

    // Layer 2: `worker_threads.Worker` with strict heap/stack limits and empty env.
    // Re-executes THIS exact bundled file (`__filename`), working identically under
    // Electron 43 `OnlyLoadAppFromAsar: true` and Node 22 `--permission --allow-worker`.
    const worker = new Worker(__filename, {
      resourceLimits: {
        maxOldGenerationSizeMb: 64,
        maxYoungGenerationSizeMb: 16,
        stackSizeMb: 2,
      },
      env: {},
      workerData: { mode: "sandbox-worker" },
    });
    activeWorker = worker;

    worker.on("message", (msg: WorkflowScriptHostOutboundFrame) => {
      sendToParent(msg);
      if (msg.type === "complete" || msg.type === "error") {
        void terminateWorkerAndExit(0);
      }
    });

    worker.on("error", (err) => {
      sendToParent({
        type: "error",
        errorKind: "script",
        error: err instanceof Error ? err.message : String(err),
      });
      void terminateWorkerAndExit(1);
    });

    worker.on("exit", (code) => {
      if (!terminating) {
        sendToParent({
          type: "error",
          errorKind: "script",
          error: `Workflow sandbox worker exited unexpectedly (code ${code}).`,
        });
        void terminateWorkerAndExit(code === 0 ? 0 : 1);
      }
    });

    worker.postMessage(frame);
  };

  if (electronPort) {
    electronPort.on("message", (event) => handleParentMessage(event.data));
    electronPort.start?.();
  } else {
    process.on("message", handleParentMessage);
    process.on("disconnect", () => {
      void terminateWorkerAndExit(0);
    });
  }

  sendToParent({ type: "ready", launchToken });
}

if (isMainThread) {
  runHostProcessMainThread();
} else {
  runSandboxWorker();
}
