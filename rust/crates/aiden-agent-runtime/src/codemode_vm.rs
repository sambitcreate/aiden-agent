//! The embedded QuickJS VM behind codemode (`@earendil-works/pi-codemode` `runtime/vm.ts` + the
//! worker launcher of `CodemodeSandbox`).
//!
//! TS runs every script in its own QuickJS VM on a worker thread; here every script gets its own
//! `rquickjs` runtime on its own OS thread, so nothing depends on a system `node`. The VM evaluates
//! the TS prelude verbatim (`codemode_prelude.js`): it locks the built-ins, keeps the host bridge in
//! a closure, and builds `tools`, `ALL_TOOLS`, `text`/`image`/`exit`, `console.*`, `store`/`load` and
//! the configured globals on top of it. The host side (`codemode.rs`) owns the tool table, the
//! deadline and cancellation, and answers calls through [`VmResult`]s.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc as std_mpsc;
use std::thread::JoinHandle;

use rquickjs::context::EvalOptions;
use rquickjs::{Context, Ctx, Function, Object, Runtime, Value};
use tokio::sync::mpsc;

use crate::codemode::CodemodeOutputItem;

/// `PRELUDE_SOURCE`, with its limits substituted as the TS template does.
const PRELUDE_SOURCE: &str = include_str!("codemode_prelude.js");

/// The VM's heap limit (`memoryLimitBytes: 32 * 1024 * 1024` in `pi-codemode.ts`).
const MEMORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;
/// QuickJS's own stack guard: deep recursion throws a catchable `RangeError` instead of overflowing
/// the thread. The thread's stack is larger than this guard.
const MAX_STACK_SIZE: usize = 1024 * 1024;
const VM_THREAD_STACK: usize = 8 * 1024 * 1024;

/// One tool or global declared to the prelude (`toolsJson` / `globalsJson` entries).
#[derive(Debug, Clone)]
pub(crate) struct VmTool {
    pub name: String,
    pub js_name: String,
    pub description: String,
}

#[derive(Debug, Clone)]
pub(crate) struct VmGlobal {
    pub name: String,
    pub spread: bool,
}

/// What the host hands the VM to start one script.
#[derive(Debug, Clone)]
pub(crate) struct VmStart {
    pub code: String,
    pub tools: Vec<VmTool>,
    pub globals: Vec<VmGlobal>,
    /// `serializeStore(store)`: key -> JSON text.
    pub store: Vec<(String, String)>,
    /// Optional heap memory limit override (defaults to `MEMORY_LIMIT_BYTES`).
    pub memory_limit_bytes: Option<usize>,
}

/// Messages the VM posts to the host (`WorkerToHostMessage`).
#[derive(Debug)]
pub(crate) enum VmEvent {
    Call { id: u64, tool: bool, name: String, args: Option<String> },
    Output(CodemodeOutputItem),
    Done { ok: bool, payload: Option<String>, writes: Option<String> },
    Crash(String),
}

/// A call's answer (`{ type: "result", id, ok, payload }`).
#[derive(Debug)]
pub(crate) struct VmResult {
    pub id: u64,
    pub ok: bool,
    pub payload: Option<String>,
}

/// A running VM: drop `results` and set `stop` to end it, then join.
pub(crate) struct VmHandle {
    pub results: std_mpsc::Sender<VmResult>,
    pub stop: Arc<AtomicBool>,
    pub thread: Option<JoinHandle<()>>,
}

impl VmHandle {
    /// Interrupts the script at its next poll and lets the thread unwind.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// `startVm`: spawns the VM thread. Failures after the VM exists arrive as [`VmEvent::Crash`].
pub(crate) fn start_vm(start: VmStart, events: mpsc::UnboundedSender<VmEvent>) -> Result<VmHandle, String> {
    let (results_tx, results_rx) = std_mpsc::channel::<VmResult>();
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name("aiden-codemode-vm".to_owned())
        .stack_size(VM_THREAD_STACK)
        .spawn(move || run_vm(start, &events, &results_rx, &thread_stop))
        .map_err(|error| error.to_string())?;
    Ok(VmHandle { results: results_tx, stop, thread: Some(thread) })
}

fn crash(events: &mpsc::UnboundedSender<VmEvent>, message: String) {
    drop(events.send(VmEvent::Crash(message)));
}

fn run_vm(
    start: VmStart,
    events: &mpsc::UnboundedSender<VmEvent>,
    results: &std_mpsc::Receiver<VmResult>,
    stop: &Arc<AtomicBool>,
) {
    let runtime = match Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => return crash(events, format!("Error: {error}")),
    };
    runtime.set_memory_limit(start.memory_limit_bytes.unwrap_or(MEMORY_LIMIT_BYTES));
    runtime.set_max_stack_size(MAX_STACK_SIZE);
    let interrupt = Arc::clone(stop);
    runtime.set_interrupt_handler(Some(Box::new(move || interrupt.load(Ordering::SeqCst))));
    let context = match Context::full(&runtime) {
        Ok(context) => context,
        Err(error) => return crash(events, format!("Error: {error}")),
    };
    context.with(|ctx| {
        let Some(session) = boot(&ctx, &start, events, stop) else { return };
        while let Ok(result) = results.recv() {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let payload = match result.payload {
                Some(payload) => rquickjs::String::from_str(ctx.clone(), &payload).map(rquickjs::String::into_value),
                None => Ok(Value::new_undefined(ctx.clone())),
            };
            let settled = payload.and_then(|payload| {
                session.settle.call::<_, ()>((result.id as f64, result.ok, payload, Value::new_undefined(ctx.clone())))
            });
            if let Err(error) = settled {
                if !stop.load(Ordering::SeqCst) {
                    crash(events, describe_rust_error(&ctx, error));
                }
                return;
            }
            if !drain(&ctx, &session, events, stop) {
                return;
            }
        }
    });
}

/// The prelude's `{ settle, run, stalled }` handles.
struct Session<'js> {
    settle: Function<'js>,
    stalled: Function<'js>,
}

fn boot<'js>(
    ctx: &Ctx<'js>,
    start: &VmStart,
    events: &mpsc::UnboundedSender<VmEvent>,
    stop: &Arc<AtomicBool>,
) -> Option<Session<'js>> {
    let booted = (|| -> rquickjs::Result<(Session<'js>, Function<'js>)> {
        let bridge = bridge(ctx, events.clone())?;
        let mut options = EvalOptions::default();
        options.strict = false;
        options.filename = Some("codemode-prelude.js".to_owned());
        let prelude: Function<'js> = ctx.eval_with_options(PRELUDE_SOURCE, options)?;
        let tools: Vec<aiden_json::Value> = start
            .tools
            .iter()
            .map(|tool| {
                aiden_json::json!({ "name": tool.name.as_str(), "jsName": tool.js_name.as_str(), "description": tool.description.as_str() })
            })
            .collect();
        let globals: Vec<aiden_json::Value> = start
            .globals
            .iter()
            .map(|global| aiden_json::json!({ "name": global.name.as_str(), "spread": global.spread }))
            .collect();
        let mut store = aiden_json::Object::new();
        for (key, json) in &start.store {
            store.insert(key.clone(), aiden_json::Value::from(json.clone()));
        }
        let api: Object<'js> = prelude.call((
            bridge,
            aiden_json::to_string(&aiden_json::Value::Array(tools)),
            aiden_json::to_string(&aiden_json::Value::Array(globals)),
            aiden_json::to_string(&aiden_json::Value::Object(store)),
            // `pendingJson`: Aiden starts a script only when its tools are there.
            "[]",
        ))?;
        let settle: Function<'js> = api.get("settle")?;
        let run: Function<'js> = api.get("run")?;
        let stalled: Function<'js> = api.get("stalled")?;
        Ok((Session { settle, stalled }, run))
    })();
    let (session, run) = match booted {
        Ok(booted) => booted,
        Err(error) => {
            if !stop.load(Ordering::SeqCst) {
                crash(events, describe_rust_error(ctx, error));
            }
            return None;
        }
    };
    // The prefix shares the first line with the script so reported line numbers match the script
    // as written.
    let mut options = EvalOptions::default();
    options.strict = false;
    options.filename = Some("codemode.js".to_owned());
    let source = format!("(async () => {{{}\n}})", start.code);
    let script: Function<'js> = match ctx.eval_with_options(source, options) {
        Ok(script) => script,
        Err(rquickjs::Error::Exception) => {
            let error = describe_exception(&ctx.catch());
            drop(events.send(VmEvent::Done { ok: false, payload: Some(error), writes: None }));
            return None;
        }
        Err(error) => {
            crash(events, describe_rust_error(ctx, error));
            return None;
        }
    };
    if let Err(error) = run.call::<_, ()>((script,)) {
        if !stop.load(Ordering::SeqCst) {
            crash(events, describe_rust_error(ctx, error));
        }
        return None;
    }
    drain(ctx, &session, events, stop).then_some(session)
}

/// Runs queued promise jobs, then fails a script that waits on nothing that can ever resume it.
fn drain(ctx: &Ctx<'_>, session: &Session<'_>, events: &mpsc::UnboundedSender<VmEvent>, stop: &AtomicBool) -> bool {
    // A job only fails for uncatchable errors, such as an interrupt.
    if ctx.drain_jobs().is_err() {
        if !stop.load(Ordering::SeqCst) {
            crash(events, "Error: Promise job failed".to_owned());
        }
        return false;
    }
    match session.stalled.call::<_, Value<'_>>(()) {
        Ok(_) => true,
        Err(error) => {
            if !stop.load(Ordering::SeqCst) {
                crash(events, describe_rust_error(ctx, error));
            }
            false
        }
    }
}

/// `bridge(kind, a, b, c)`: called from the prelude with primitives only.
fn bridge<'js>(ctx: &Ctx<'js>, events: mpsc::UnboundedSender<VmEvent>) -> rquickjs::Result<Function<'js>> {
    Function::new(ctx.clone(), move |kind: String, a: Value<'js>, b: Value<'js>, c: Value<'js>| {
        let text =
            |value: &Value<'js>| -> Option<String> { value.as_string().and_then(|string| string.to_string().ok()) };
        let event = match kind.as_str() {
            "call" | "global" => VmEvent::Call {
                id: a.as_number().unwrap_or_default() as u64,
                tool: kind == "call",
                name: text(&b).unwrap_or_default(),
                args: text(&c),
            },
            "output" => {
                let data = text(&b).unwrap_or_default();
                match text(&a).as_deref() {
                    Some("image") => CodemodeOutputItem::Image { data, mime_type: text(&c).unwrap_or_default() }.into(),
                    Some("console") => CodemodeOutputItem::Text { text: data, console: true }.into(),
                    _ => CodemodeOutputItem::Text { text: data, console: false }.into(),
                }
            }
            "done" => VmEvent::Done { ok: a.as_bool().unwrap_or(false), payload: text(&b), writes: text(&c) },
            _ => return,
        };
        drop(events.send(event));
    })
}

impl From<CodemodeOutputItem> for VmEvent {
    fn from(item: CodemodeOutputItem) -> Self {
        Self::Output(item)
    }
}

/// `describeException(error)`: `{ name, message, stack }` with the stack led by `Name: message`.
fn describe_exception(value: &Value<'_>) -> String {
    let (name, message, stack) = match value.as_object() {
        Some(object) => (
            object.get::<_, Option<String>>("name").ok().flatten().unwrap_or_else(|| "Error".to_owned()),
            object.get::<_, Option<String>>("message").ok().flatten().unwrap_or_default(),
            object.get::<_, Option<String>>("stack").ok().flatten(),
        ),
        None => ("Error".to_owned(), String::new(), None),
    };
    let head = if message.is_empty() { name.clone() } else { format!("{name}: {message}") };
    let stack = match stack.as_deref().map(str::trim_end) {
        Some(stack) if !stack.is_empty() => format!("{head}\n{stack}"),
        _ => head,
    };
    aiden_json::to_string(&aiden_json::json!({ "name": name, "message": message, "stack": stack }))
}

/// `crashMessage(error)` for a failure outside the script (`Name: message`).
fn describe_rust_error(ctx: &Ctx<'_>, error: rquickjs::Error) -> String {
    if matches!(error, rquickjs::Error::Exception) {
        let value = ctx.catch();
        if let Some(object) = value.as_object() {
            let name = object.get::<_, Option<String>>("name").ok().flatten().unwrap_or_else(|| "Error".to_owned());
            let message = object.get::<_, Option<String>>("message").ok().flatten().unwrap_or_default();
            return format!("{name}: {message}");
        }
        return "Error: The VM threw a value that cannot be described".to_owned();
    }
    format!("Error: {error}")
}
