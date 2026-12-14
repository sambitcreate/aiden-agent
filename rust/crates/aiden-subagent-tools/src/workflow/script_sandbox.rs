//! Embedded QuickJS Workflow Script Sandbox (`rquickjs`, no system `node` dependency).
//!
//! 1:1 behavioral port of `main/services/subagents/workflow-script-worker.ts` +
//! `workflow-script-process.ts`:
//! - Runs each workflow script in a fresh, isolated `rquickjs::Runtime` + `Context` on a
//!   dedicated OS worker thread with bounded heap (64 MiB) and stack (4 MiB).
//! - Preemptive bytecode interrupt handler enforces `WORKFLOW_SCRIPT_CPU_TIMEOUT` on both
//!   pre-await and post-await synchronous spin loops, and stops immediately on abort.
//! - Locks `Function.prototype.constructor` (plus async/generator variants), `eval`, and
//!   `Error.prepareStackTrace`, deletes host globals, and freezes all guest intrinsics.
//! - All IPC frames (`Ready`, `Run`, `Host`, `Log`, `Complete`, `Error`) are constructed
//!   natively in Rust (never by `JSON.stringify` of a guest-reachable object), preventing
//!   `#253-1` prototype-climb frame forgery structurally.
//! - Tracks every `runs.run` / `runs.host` launch via a `Proxy`-wrapped Promise so `await`,
//!   `.then`/`.catch`/`.finally`, `Promise.all`, and `runs.all` mark launches observed while
//!   fire-and-forget launches fail closed with `WORKFLOW_UNAWAITED_LAUNCH`.

use aiden_core::{Clock as _, SystemClock};
use async_trait::async_trait;
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use tokio::sync::{Mutex, mpsc};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkflowScriptInboundFrame {
    Start {
        script: String,
        #[serde(default)]
        args: serde_json::Value,
        #[serde(rename = "allowHost")]
        allow_host: bool,
        #[serde(rename = "maxChildCalls", default, skip_serializing_if = "Option::is_none")]
        max_child_calls: Option<usize>,
        #[serde(rename = "maxHostCalls", default, skip_serializing_if = "Option::is_none")]
        max_host_calls: Option<usize>,
        #[serde(rename = "cpuTimeoutMs", default, skip_serializing_if = "Option::is_none")]
        cpu_timeout_ms: Option<u64>,
    },
    Response {
        #[serde(rename = "callId")]
        call_id: u64,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(rename = "errorCode", default, skip_serializing_if = "Option::is_none")]
        error_code: Option<String>,
    },
    Abort {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkflowScriptOutboundFrame {
    Ready {
        #[serde(rename = "launchToken")]
        launch_token: String,
    },
    Run {
        #[serde(rename = "callId")]
        call_id: u64,
        key: String,
        params: serde_json::Value,
    },
    Host {
        #[serde(rename = "callId")]
        call_id: u64,
        key: String,
        params: serde_json::Value,
    },
    Log {
        level: String,
        message: String,
    },
    Complete {
        value: serde_json::Value,
    },
    Error {
        error: String,
        #[serde(rename = "errorKind", default)]
        error_kind: String,
        #[serde(rename = "errorCode", default)]
        error_code: Option<String>,
    },
}

/// Abstract process handle for workflow script host (`WorkflowScriptProcessHandle`).
#[async_trait]
pub trait WorkflowScriptProcessHandle: Send + Sync {
    async fn post_message(&self, frame: WorkflowScriptInboundFrame) -> Result<(), String>;
    async fn next_message(&self) -> Option<WorkflowScriptOutboundFrame>;
    async fn terminate(&self);
    async fn kill_hard(&self);
    async fn has_exited(&self) -> bool;
}

/// Bootstrap script evaluated once per fresh QuickJS context BEFORE any guest code runs.
///
/// Captures clean references to intrinsics, constructs the frozen `runs`, `console`, `emit`,
/// and `args` bindings backed by native Rust frame emitters, locks `Function.prototype.constructor`
/// and `eval`, and freezes all guest intrinsics.
const QUICKJS_BOOTSTRAP_SOURCE: &str = r##"(function __aidenBootstrap(nativeBridge, configJson, argsJson) {
  "use strict";
  const config = JSON.parse(configJson);
  const allowHost = config.allowHost === true;
  const maxChildCalls = Number(config.maxChildCalls) || 32;
  const maxHostCalls = Number(config.maxHostCalls) || 16;
  const maxLogEvents = Number(config.maxLogEvents) || 64;
  const maxLogChars = Number(config.maxLogChars) || 256;
  const keyPattern = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;

  const NativeObject = Object;
  const NativeArray = Array;
  const NativeFunction = Function;
  const NativeFunctionProto = Function.prototype;
  const NativePromise = Promise;
  const NativeError = Error;
  const NativeTypeError = TypeError;
  const NativeMap = Map;
  const NativeSet = Set;
  const NativeWeakMap = WeakMap;
  const NativeProxy = Proxy;
  const NativeJSONParse = JSON.parse;
  const NativeJSONStringify = JSON.stringify;
  const NativeDefineProperty = Object.defineProperty;
  const NativeGetOwnPropertyDescriptor = Object.getOwnPropertyDescriptor;
  const NativeFreeze = Object.freeze;
  const NativeCreate = Object.create;
  const NativeKeys = Object.keys;
  const NativeEntries = Object.entries;
  const NativeIsArray = Array.isArray;
  const NativePromiseThen = Promise.prototype.then;
  const NativePromiseCatch = Promise.prototype.catch;
  const NativePromiseFinally = Promise.prototype.finally;
  const NativePromiseReject = Promise.reject.bind(Promise);
  const NativePromiseAll = Promise.all.bind(Promise);
  const NativePromiseResolve = Promise.resolve.bind(Promise);
  const NativeReflectGet = Reflect.get;

  const pending = new NativeMap();
  const launched = new NativeMap();
  const proxyToCallIds = new NativeWeakMap();
  let nextCallId = 0;
  let childCallCount = 0;
  let hostCallCount = 0;
  let logEventCount = 0;
  let finished = false;

  const freezeDeep = (val) => {
    if (!val || typeof val !== "object") return val;
    if (NativeIsArray(val)) {
      for (let i = 0; i < val.length; i += 1) freezeDeep(val[i]);
    } else {
      const ks = NativeKeys(val);
      for (let i = 0; i < ks.length; i += 1) freezeDeep(val[ks[i]]);
    }
    return NativeFreeze(val);
  };

  const makeError = (message, code) => {
    const err = new NativeError(String(message));
    if (code) {
      try { err.code = String(code); } catch {}
    }
    return err;
  };

  const formatBoundedArg = (value, depth) => {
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
      const j = NativeJSONStringify(value);
      if (typeof j === "string") return j;
    } catch {}
    return "[Object]";
  };

  const sendLog = (level, parts) => {
    if (logEventCount >= maxLogEvents) return;
    logEventCount += 1;
    const formatted = [];
    for (let i = 0; i < parts.length; i += 1) {
      formatted.push(formatBoundedArg(parts[i], 0));
    }
    const raw = formatted.join(" ");
    const truncated = raw.length > maxLogChars ? raw.slice(0, maxLogChars) : raw;
    nativeBridge.sendLog(String(level), String(truncated));
  };

  const markObserved = (callIds) => {
    if (!callIds) return;
    for (const id of callIds) {
      const entry = launched.get(id);
      if (entry) entry.observed = true;
    }
  };

  const createTrackedPromise = (callId, key, kind) => {
    let resolveFn, rejectFn;
    const originalPromise = new NativePromise((res, rej) => {
      resolveFn = res;
      rejectFn = rej;
    });
    pending.set(callId, { resolve: resolveFn, reject: rejectFn, key, kind });
    launched.set(callId, { key, kind, settled: false, observed: false });
    const callIds = new NativeSet([callId]);

    const proxy = new NativeProxy(originalPromise, {
      get(target, prop, receiver) {
        if (prop === "then") {
          markObserved(callIds);
          return function then(onFulfilled, onRejected) {
            return NativePromiseThen.call(target, onFulfilled, onRejected);
          };
        }
        if (prop === "catch") {
          markObserved(callIds);
          return function catchFn(onRejected) {
            return NativePromiseCatch.call(target, onRejected);
          };
        }
        if (prop === "finally") {
          markObserved(callIds);
          return function finallyFn(onFinally) {
            return NativePromiseFinally.call(target, onFinally);
          };
        }
        const value = NativeReflectGet(target, prop, target);
        return typeof value === "function" ? value.bind(target) : value;
      },
    });
    proxyToCallIds.set(proxy, callIds);
    return proxy;
  };

  const validateKey = (key, kind) => {
    if (typeof key !== "string" || !keyPattern.test(key)) {
      throw makeError("Invalid workflow " + kind + " key: expected 1-64 safe identifier chars.");
    }
  };

  const serializeParams = (params, kind) => {
    if (!params || typeof params !== "object" || NativeIsArray(params)) {
      throw makeError("runs." + kind + " params must be a plain JSON object.");
    }
    const json = NativeJSONStringify(params);
    if (typeof json !== "string" || nativeBridge.byteLength(json) > 65536) {
      throw makeError("runs." + kind + " params exceed 64 KiB.");
    }
    return json;
  };

  function runsRun(key, params) {
    validateKey(key, "run");
    if (childCallCount >= maxChildCalls) {
      throw makeError("Workflow exceeded maximum child calls (" + maxChildCalls + ").");
    }
    const paramsJson = serializeParams(params, "run");
    childCallCount += 1;
    const callId = ++nextCallId;
    const promise = createTrackedPromise(callId, key, "run");
    nativeBridge.sendRun(callId, key, paramsJson);
    return promise;
  }

  function runsHost(key, params) {
    validateKey(key, "host");
    if (!allowHost) {
      const err = makeError(
        "WORKFLOW_HOST_FORBIDDEN_IN_ADHOC_SCRIPT: runs.host is forbidden in ad-hoc workflow scripts.",
        "WORKFLOW_HOST_FORBIDDEN_IN_ADHOC_SCRIPT"
      );
      return NativePromiseReject(err);
    }
    if (hostCallCount >= maxHostCalls) {
      throw makeError("Workflow exceeded maximum host calls (" + maxHostCalls + ").");
    }
    const paramsJson = serializeParams(params, "host");
    hostCallCount += 1;
    const callId = ++nextCallId;
    const promise = createTrackedPromise(callId, key, "host");
    nativeBridge.sendHost(callId, key, paramsJson);
    return promise;
  }

  function runsAll(entries) {
    if (!NativeIsArray(entries)) {
      throw makeError("runs.all expects an array of run descriptors or promises.");
    }
    const promises = [];
    for (let i = 0; i < entries.length; i += 1) {
      const item = entries[i];
      if (item && typeof item === "object" && typeof item.then === "function") {
        const ids = proxyToCallIds.get(item);
        if (ids) markObserved(ids);
        promises.push(item);
      } else if (item && typeof item === "object") {
        const key = typeof item.key === "string" ? item.key : "item-" + i;
        const copy = NativeCreate(null);
        const ks = NativeKeys(item);
        for (let j = 0; j < ks.length; j += 1) {
          const k = ks[j];
          if (k !== "key") copy[k] = item[k];
        }
        promises.push(runsRun(key, copy));
      } else {
        throw makeError("runs.all entries must be run descriptors or promises.");
      }
    }
    return NativePromiseAll(promises);
  }

  const makeFrozenNullProto = (entries) => {
    const out = NativeCreate(null);
    const pairs = NativeEntries(entries);
    for (let i = 0; i < pairs.length; i += 1) {
      NativeDefineProperty(out, pairs[i][0], {
        value: pairs[i][1],
        enumerable: true,
        writable: false,
        configurable: false,
      });
    }
    return NativeFreeze(out);
  };

  const scriptRuns = makeFrozenNullProto({
    run: function run(key, params) { return runsRun(key, params); },
    all: function all(entries) { return runsAll(entries); },
    host: function host(key, params) { return runsHost(key, params); },
  });

  const scriptConsole = makeFrozenNullProto({
    log: function log() { sendLog("log", Array.prototype.slice.call(arguments)); },
    warn: function warn() { sendLog("warn", Array.prototype.slice.call(arguments)); },
    error: function error() { sendLog("error", Array.prototype.slice.call(arguments)); },
  });

  const scriptEmit = function emit(name, payload) {
    const label = typeof name === "string" ? name : String(name);
    if (payload === undefined) sendLog("emit", [label]);
    else sendLog("emit", [label, payload]);
  };

  const frozenArgs = freezeDeep(NativeJSONParse(argsJson));

  const collectUnawaitedCalls = () => {
    const leaked = [];
    for (const [id, info] of launched.entries()) {
      if (!info.observed || pending.has(id)) {
        leaked.push(info.key);
      }
    }
    return leaked;
  };

  const handleResponseJson = (respJson) => {
    if (finished) return;
    const msg = NativeJSONParse(respJson);
    const entry = pending.get(msg.callId);
    if (!entry) return;
    pending.delete(msg.callId);
    const info = launched.get(msg.callId);
    if (info) info.settled = true;
    if (msg.ok) {
      const guestVal = msg.value === undefined ? undefined : NativeJSONParse(NativeJSONStringify(msg.value));
      entry.resolve(guestVal);
    } else {
      entry.reject(makeError(msg.error || "Workflow call failed.", msg.errorCode));
    }
  };

  const onTopLevelFulfilled = (value) => {
    if (finished) return;
    finished = true;
    const leaked = collectUnawaitedCalls();
    if (leaked.length > 0) {
      nativeBridge.sendError(
        "unawaited-launch",
        "WORKFLOW_UNAWAITED_LAUNCH",
        "Workflow script returned with unawaited run(s): " + leaked.join(", ")
      );
      return;
    }
    let serialized = "null";
    try {
      if (value !== undefined) {
        const s = NativeJSONStringify(value);
        if (typeof s !== "string") {
          nativeBridge.sendError("serialization", "", "Workflow script return value is not JSON-serializable.");
          return;
        }
        serialized = s;
      }
    } catch {
      nativeBridge.sendError("serialization", "", "Workflow script return value is not JSON-serializable.");
      return;
    }
    nativeBridge.sendComplete(serialized);
  };

  const onTopLevelRejected = (err) => {
    if (finished) return;
    finished = true;
    const msg = err && typeof err.message === "string" ? err.message : String(err);
    const code = err && typeof err.code === "string" ? err.code : "";
    nativeBridge.sendError("script", code, msg);
  };

  const attachTopLevel = (topPromise) => {
    const ids = proxyToCallIds.get(topPromise);
    if (ids) markObserved(ids);
    NativePromiseThen.call(
      NativePromiseResolve(topPromise),
      onTopLevelFulfilled,
      onTopLevelRejected
    );
  };

  // Expose frozen sandbox bindings on globalThis.
  NativeDefineProperty(globalThis, "args", { value: frozenArgs, enumerable: true, writable: false, configurable: false });
  NativeDefineProperty(globalThis, "runs", { value: scriptRuns, enumerable: true, writable: false, configurable: false });
  NativeDefineProperty(globalThis, "console", { value: scriptConsole, enumerable: true, writable: false, configurable: false });
  NativeDefineProperty(globalThis, "emit", { value: scriptEmit, enumerable: true, writable: false, configurable: false });

  // Lock down code generation and host-like globals BEFORE freezing intrinsics.
  const lockProp = (obj, key, value) => {
    try {
      const desc = NativeGetOwnPropertyDescriptor(obj, key);
      if (desc && desc.configurable === false) return;
      NativeDefineProperty(obj, key, { value, writable: false, enumerable: false, configurable: false });
    } catch {}
  };
  const refuseCtor = function Function() {
    throw new NativeTypeError("Code generation is disabled in workflow scripts.");
  };
  lockProp(NativeError, "prepareStackTrace", undefined);
  for (const proto of [
    NativeFunctionProto,
    Object.getPrototypeOf(async function () {}),
    Object.getPrototypeOf(function* () {}),
    Object.getPrototypeOf(async function* () {}),
  ]) {
    lockProp(proto, "constructor", refuseCtor);
  }
  lockProp(globalThis, "eval", refuseCtor);
  lockProp(globalThis, "Function", refuseCtor);
  for (const name of [
    "WebAssembly", "SharedArrayBuffer", "Atomics", "fetch", "process", "require", "Buffer",
    "setTimeout", "setInterval", "setImmediate", "clearTimeout", "clearInterval", "clearImmediate",
    "queueMicrotask", "print", "std", "os"
  ]) {
    try { delete globalThis[name]; } catch {}
    try { lockProp(globalThis, name, undefined); } catch {}
  }

  for (const target of [
    NativeObject, NativeObject.prototype, NativeArray, NativeArray.prototype,
    NativePromise, NativePromise.prototype, NativeFunction, NativeFunctionProto,
    NativeError, NativeError.prototype, NativeTypeError, NativeTypeError.prototype,
    RangeError, RangeError.prototype, SyntaxError, SyntaxError.prototype,
    JSON, Math, String.prototype, Number.prototype, Boolean.prototype,
    RegExp.prototype, Date.prototype, NativeMap.prototype, NativeSet.prototype,
  ]) {
    try { NativeFreeze(target); } catch {}
  }

  return {
    handleResponseJson,
    attachTopLevel,
  };
})"##;

struct EmbeddedWorkflowScriptProcess {
    in_tx: std_mpsc::Sender<WorkflowScriptInboundFrame>,
    out_rx: Mutex<mpsc::UnboundedReceiver<WorkflowScriptOutboundFrame>>,
    aborted: Arc<AtomicBool>,
    exited: Arc<AtomicBool>,
}

impl Drop for EmbeddedWorkflowScriptProcess {
    fn drop(&mut self) {
        self.aborted.store(true, Ordering::SeqCst);
        drop(self.in_tx.send(WorkflowScriptInboundFrame::Abort { reason: Some("dropped".to_owned()) }));
    }
}

#[async_trait]
impl WorkflowScriptProcessHandle for EmbeddedWorkflowScriptProcess {
    async fn post_message(&self, frame: WorkflowScriptInboundFrame) -> Result<(), String> {
        if matches!(frame, WorkflowScriptInboundFrame::Abort { .. }) {
            self.aborted.store(true, Ordering::SeqCst);
        }
        self.in_tx.send(frame).map_err(|_| "Workflow script sandbox worker closed.".to_owned())
    }

    async fn next_message(&self) -> Option<WorkflowScriptOutboundFrame> {
        self.out_rx.lock().await.recv().await
    }

    async fn terminate(&self) {
        self.aborted.store(true, Ordering::SeqCst);
        drop(self.in_tx.send(WorkflowScriptInboundFrame::Abort { reason: Some("terminate".to_owned()) }));
    }

    async fn kill_hard(&self) {
        self.aborted.store(true, Ordering::SeqCst);
        drop(self.in_tx.send(WorkflowScriptInboundFrame::Abort { reason: Some("kill_hard".to_owned()) }));
    }

    async fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }
}

fn format_quickjs_error(ctx: &rquickjs::Ctx<'_>, err: rquickjs::Error) -> String {
    let caught = ctx.catch();
    if !caught.is_undefined() && !caught.is_null() {
        if let Some(exc) = caught.as_exception() {
            if let Some(msg) = exc.message() {
                return msg;
            }
            return exc.to_string();
        }
        if let Ok(s) = caught.get::<String>() {
            return s;
        }
    }
    err.to_string()
}

fn run_quickjs_worker(
    in_rx: std_mpsc::Receiver<WorkflowScriptInboundFrame>,
    out_tx: mpsc::UnboundedSender<WorkflowScriptOutboundFrame>,
    aborted: Arc<AtomicBool>,
    exited: Arc<AtomicBool>,
) {
    struct ExitGuard(Arc<AtomicBool>);
    impl Drop for ExitGuard {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let _exit_guard = ExitGuard(exited);

    let rt = match Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                error: format!("Failed to initialize embedded JS runtime: {e}"),
                error_kind: "script".to_owned(),
                error_code: None,
            }));
            return;
        }
    };
    rt.set_memory_limit(64 * 1024 * 1024);
    rt.set_max_stack_size(4 * 1024 * 1024);
    rt.set_gc_threshold(4 * 1024 * 1024);

    let clock = SystemClock::new();
    let deadline_ms = Arc::new(AtomicU64::new(0));
    let timed_out = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));

    {
        let i_aborted = Arc::clone(&aborted);
        let i_deadline = Arc::clone(&deadline_ms);
        let i_timed_out = Arc::clone(&timed_out);
        let i_clock = SystemClock::new();
        rt.set_interrupt_handler(Some(Box::new(move || {
            if i_aborted.load(Ordering::SeqCst) {
                return true;
            }
            let dl = i_deadline.load(Ordering::Relaxed);
            if dl > 0 {
                let now_ms = i_clock.now_ms().max(0) as u64;
                if now_ms >= dl {
                    i_timed_out.store(true, Ordering::SeqCst);
                    return true;
                }
            }
            false
        })));
    }

    let context = match Context::full(&rt) {
        Ok(ctx) => ctx,
        Err(e) => {
            drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                error: format!("Failed to initialize embedded JS context: {e}"),
                error_kind: "script".to_owned(),
                error_code: None,
            }));
            return;
        }
    };

    if out_tx.send(WorkflowScriptOutboundFrame::Ready { launch_token: "quickjs-sandbox-ready".to_owned() }).is_err() {
        return;
    }

    context.with(|ctx| {
        let mut handle_response_fn: Option<Function<'_>> = None;
        let mut cpu_timeout_ms: u64 = 5_000;

        let arm_cpu = |timeout_ms: u64| {
            let now_ms = clock.now_ms().max(0) as u64;
            deadline_ms.store(now_ms.saturating_add(timeout_ms), Ordering::SeqCst);
        };
        let disarm_cpu = || {
            deadline_ms.store(0, Ordering::SeqCst);
        };

        let emit_timeout_if_needed = |timeout_ms: u64| -> bool {
            if timed_out.load(Ordering::SeqCst) {
                if !finished.swap(true, Ordering::SeqCst) {
                    drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                        error: format!("Workflow script exceeded CPU slice timeout ({timeout_ms}ms)."),
                        error_kind: "timeout".to_owned(),
                        error_code: Some("WORKFLOW_SCRIPT_CPU_TIMEOUT".to_owned()),
                    }));
                }
                return true;
            }
            false
        };

        while let Ok(frame) = in_rx.recv() {
            if aborted.load(Ordering::SeqCst) || finished.load(Ordering::SeqCst) {
                break;
            }
            match frame {
                WorkflowScriptInboundFrame::Abort { .. } => {
                    aborted.store(true, Ordering::SeqCst);
                    break;
                }
                WorkflowScriptInboundFrame::Start {
                    script,
                    args,
                    allow_host,
                    max_child_calls,
                    max_host_calls,
                    cpu_timeout_ms: req_timeout,
                } => {
                    if handle_response_fn.is_some() {
                        continue;
                    }
                    cpu_timeout_ms = req_timeout.unwrap_or(5_000).clamp(50, 30_000);

                    // Build native Rust frame bridge object (never relies on guest JSON.stringify for envelopes).
                    let bridge = match rquickjs::Object::new(ctx.clone()) {
                        Ok(b) => b,
                        Err(e) => {
                            drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                                error: format!("Sandbox bridge init failed: {e}"),
                                error_kind: "script".to_owned(),
                                error_code: None,
                            }));
                            break;
                        }
                    };

                    let tx_run = out_tx.clone();
                    let fin_run = Arc::clone(&finished);
                    let send_run = Function::new(ctx.clone(), move |call_id: u64, key: String, params_json: String| {
                        if fin_run.load(Ordering::SeqCst) {
                            return;
                        }
                        let params = serde_json::from_str::<serde_json::Value>(&params_json)
                            .unwrap_or_else(|_| serde_json::json!({}));
                        drop(tx_run.send(WorkflowScriptOutboundFrame::Run { call_id, key, params }));
                    });

                    let tx_host = out_tx.clone();
                    let fin_host = Arc::clone(&finished);
                    let send_host =
                        Function::new(ctx.clone(), move |call_id: u64, key: String, params_json: String| {
                            if fin_host.load(Ordering::SeqCst) {
                                return;
                            }
                            let params = serde_json::from_str::<serde_json::Value>(&params_json)
                                .unwrap_or_else(|_| serde_json::json!({}));
                            drop(tx_host.send(WorkflowScriptOutboundFrame::Host { call_id, key, params }));
                        });

                    let tx_log = out_tx.clone();
                    let fin_log = Arc::clone(&finished);
                    let send_log = Function::new(ctx.clone(), move |level: String, message: String| {
                        if fin_log.load(Ordering::SeqCst) {
                            return;
                        }
                        drop(tx_log.send(WorkflowScriptOutboundFrame::Log { level, message }));
                    });

                    let tx_complete = out_tx.clone();
                    let fin_complete = Arc::clone(&finished);
                    let send_complete = Function::new(ctx.clone(), move |value_json: String| {
                        if fin_complete.swap(true, Ordering::SeqCst) {
                            return;
                        }
                        let value =
                            serde_json::from_str::<serde_json::Value>(&value_json).unwrap_or(serde_json::Value::Null);
                        drop(tx_complete.send(WorkflowScriptOutboundFrame::Complete { value }));
                    });

                    let tx_error = out_tx.clone();
                    let fin_error = Arc::clone(&finished);
                    let send_error =
                        Function::new(ctx.clone(), move |error_kind: String, error_code: String, error: String| {
                            if fin_error.swap(true, Ordering::SeqCst) {
                                return;
                            }
                            let code = if error_code.is_empty() { None } else { Some(error_code) };
                            drop(tx_error.send(WorkflowScriptOutboundFrame::Error {
                                error,
                                error_kind,
                                error_code: code,
                            }));
                        });

                    let byte_len = Function::new(ctx.clone(), |text: String| text.len() as u64);

                    let bridge_ok = send_run
                        .and_then(|f| bridge.set("sendRun", f))
                        .and_then(|()| send_host.and_then(|f| bridge.set("sendHost", f)))
                        .and_then(|()| send_log.and_then(|f| bridge.set("sendLog", f)))
                        .and_then(|()| send_complete.and_then(|f| bridge.set("sendComplete", f)))
                        .and_then(|()| send_error.and_then(|f| bridge.set("sendError", f)))
                        .and_then(|()| byte_len.and_then(|f| bridge.set("byteLength", f)));

                    if let Err(e) = bridge_ok {
                        drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                            error: format!("Sandbox bridge binding failed: {e}"),
                            error_kind: "script".to_owned(),
                            error_code: None,
                        }));
                        break;
                    }

                    let config_json = serde_json::json!({
                        "allowHost": allow_host,
                        "maxChildCalls": max_child_calls.unwrap_or(32),
                        "maxHostCalls": max_host_calls.unwrap_or(16),
                        "maxLogEvents": 64,
                        "maxLogChars": 256,
                    })
                    .to_string();
                    let args_json = serde_json::to_string(&args).unwrap_or_else(|_| "{}".to_owned());

                    arm_cpu(cpu_timeout_ms);
                    let bootstrap_fn: Result<Function<'_>, _> = ctx.eval(QUICKJS_BOOTSTRAP_SOURCE);
                    let handles: Result<rquickjs::Object<'_>, _> = match bootstrap_fn {
                        Ok(f) => f.call((bridge, config_json, args_json)),
                        Err(e) => Err(e),
                    };
                    let handles = match handles {
                        Ok(h) => h,
                        Err(e) => {
                            disarm_cpu();
                            if !emit_timeout_if_needed(cpu_timeout_ms) && !aborted.load(Ordering::SeqCst) {
                                let msg = format_quickjs_error(&ctx, e);
                                drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                                    error: msg,
                                    error_kind: "script".to_owned(),
                                    error_code: None,
                                }));
                            }
                            break;
                        }
                    };

                    let resp_fn = match handles.get::<_, Function<'_>>("handleResponseJson") {
                        Ok(f) => f,
                        Err(e) => {
                            disarm_cpu();
                            drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                                error: format!("Missing handleResponseJson: {e}"),
                                error_kind: "script".to_owned(),
                                error_code: None,
                            }));
                            break;
                        }
                    };
                    let attach_fn = match handles.get::<_, Function<'_>>("attachTopLevel") {
                        Ok(f) => f,
                        Err(e) => {
                            disarm_cpu();
                            drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                                error: format!("Missing attachTopLevel: {e}"),
                                error_kind: "script".to_owned(),
                                error_code: None,
                            }));
                            break;
                        }
                    };
                    handle_response_fn = Some(resp_fn);

                    let wrapped = format!("(async () => {{\n\"use strict\";\n{script}\n}})()");
                    let eval_res: Result<rquickjs::Value<'_>, _> = ctx.eval(wrapped.as_bytes());
                    match eval_res {
                        Ok(top_promise) => {
                            if let Err(e) = attach_fn.call::<_, ()>((top_promise,)) {
                                disarm_cpu();
                                if !emit_timeout_if_needed(cpu_timeout_ms) && !aborted.load(Ordering::SeqCst) {
                                    let msg = format_quickjs_error(&ctx, e);
                                    if !finished.swap(true, Ordering::SeqCst) {
                                        drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                                            error: msg,
                                            error_kind: "script".to_owned(),
                                            error_code: None,
                                        }));
                                    }
                                }
                                break;
                            }
                        }
                        Err(e) => {
                            disarm_cpu();
                            if !emit_timeout_if_needed(cpu_timeout_ms) && !aborted.load(Ordering::SeqCst) {
                                let msg = format_quickjs_error(&ctx, e);
                                if !finished.swap(true, Ordering::SeqCst) {
                                    drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                                        error: msg,
                                        error_kind: "script".to_owned(),
                                        error_code: None,
                                    }));
                                }
                            }
                            break;
                        }
                    }

                    if let Err(job_err) = ctx.drain_jobs() {
                        disarm_cpu();
                        if !emit_timeout_if_needed(cpu_timeout_ms) && !aborted.load(Ordering::SeqCst) {
                            let msg = match job_err.into_value(&ctx) {
                                Ok(val) => {
                                    val.as_exception().and_then(|ex| ex.message()).unwrap_or_else(|| format!("{val:?}"))
                                }
                                Err(e) => e.to_string(),
                            };
                            if !finished.swap(true, Ordering::SeqCst) {
                                drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                                    error: msg,
                                    error_kind: "script".to_owned(),
                                    error_code: None,
                                }));
                            }
                        }
                        break;
                    }
                    disarm_cpu();
                    if emit_timeout_if_needed(cpu_timeout_ms) || finished.load(Ordering::SeqCst) {
                        break;
                    }
                }
                WorkflowScriptInboundFrame::Response { .. } => {
                    let Some(ref resp_fn) = handle_response_fn else {
                        continue;
                    };
                    let resp_json = match serde_json::to_string(&frame) {
                        Ok(s) => s,
                        Err(_) => continue,
                    };
                    arm_cpu(cpu_timeout_ms);
                    if let Err(e) = resp_fn.call::<_, ()>((resp_json,)).catch(&ctx) {
                        disarm_cpu();
                        if !emit_timeout_if_needed(cpu_timeout_ms)
                            && !aborted.load(Ordering::SeqCst)
                            && !finished.swap(true, Ordering::SeqCst)
                        {
                            drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                                error: e.to_string(),
                                error_kind: "script".to_owned(),
                                error_code: None,
                            }));
                        }
                        break;
                    }
                    if let Err(job_err) = ctx.drain_jobs() {
                        disarm_cpu();
                        if !emit_timeout_if_needed(cpu_timeout_ms) && !aborted.load(Ordering::SeqCst) {
                            let msg = match job_err.into_value(&ctx) {
                                Ok(val) => {
                                    val.as_exception().and_then(|ex| ex.message()).unwrap_or_else(|| format!("{val:?}"))
                                }
                                Err(e) => e.to_string(),
                            };
                            if !finished.swap(true, Ordering::SeqCst) {
                                drop(out_tx.send(WorkflowScriptOutboundFrame::Error {
                                    error: msg,
                                    error_kind: "script".to_owned(),
                                    error_code: None,
                                }));
                            }
                        }
                        break;
                    }
                    disarm_cpu();
                    if emit_timeout_if_needed(cpu_timeout_ms) || finished.load(Ordering::SeqCst) {
                        break;
                    }
                }
            }
        }
    });
}

/// Launch an isolated embedded QuickJS workflow script sandbox worker
/// (replaces system `node` process lookup; runs in-process on a dedicated thread with
/// bounded heap, stack, and preemptive CPU slice interrupts).
pub async fn launch_workflow_script_process() -> Result<Arc<dyn WorkflowScriptProcessHandle>, String> {
    let (in_tx, in_rx) = std_mpsc::channel::<WorkflowScriptInboundFrame>();
    let (out_tx, out_rx) = mpsc::unbounded_channel::<WorkflowScriptOutboundFrame>();
    let aborted = Arc::new(AtomicBool::new(false));
    let exited = Arc::new(AtomicBool::new(false));

    let worker_aborted = Arc::clone(&aborted);
    let worker_exited = Arc::clone(&exited);
    std::thread::Builder::new()
        .name("aiden-wf-js".to_owned())
        .spawn(move || run_quickjs_worker(in_rx, out_tx, worker_aborted, worker_exited))
        .map_err(|e| format!("Failed to spawn embedded JS workflow worker thread: {e}"))?;

    let handle = Arc::new(EmbeddedWorkflowScriptProcess { in_tx, out_rx: Mutex::new(out_rx), aborted, exited });

    // Wait for initial `ready` frame (up to 3s).
    let ready = tokio::time::timeout(std::time::Duration::from_secs(3), handle.next_message()).await;
    match ready {
        Ok(Some(WorkflowScriptOutboundFrame::Ready { .. })) => Ok(handle),
        _ => {
            handle.kill_hard().await;
            Err("Workflow script sandbox failed to become ready.".to_owned())
        }
    }
}

/// Source-compatible alias for [`launch_workflow_script_process`] (now backed by embedded QuickJS,
/// with zero dependency on a system `node` binary).
pub async fn launch_node_workflow_script_process() -> Result<Arc<dyn WorkflowScriptProcessHandle>, String> {
    launch_workflow_script_process().await
}
