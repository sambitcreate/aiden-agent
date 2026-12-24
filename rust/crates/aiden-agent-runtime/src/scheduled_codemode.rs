//! Bounded QuickJS sandbox runner for zero-token scheduled codemode checks (`B-21`, PR #1084).
//!
//! Reuses [`crate::codemode_vm::start_vm`] (the exact same `rquickjs` VM + locked-down prelude
//! used by chat `codemode`) with configurable memory limit, wall-clock timeout, sequential
//! tool-call cap, and JSON return-value extraction — zero LLM tokens.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_json::Value;
use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::codemode::{CodemodeOutputItem, to_codemode_identifier};
use crate::codemode_vm::{VmEvent, VmResult, VmStart, VmTool, start_vm};

/// Tool metadata declared to the QuickJS VM for a scheduled codemode check.
#[derive(Debug, Clone)]
pub struct QuickJsCodemodeTool {
    pub name: String,
    pub description: String,
}

/// Request to execute one wrapped scheduled codemode script in QuickJS.
#[derive(Debug, Clone)]
pub struct QuickJsCodemodeRequest {
    pub wrapped_code: String,
    pub tools: Vec<QuickJsCodemodeTool>,
    pub input_json: String,
    pub timeout_ms: u64,
    pub memory_limit_bytes: usize,
    pub max_tool_calls: usize,
}

/// Output produced by [`run_quickjs_codemode_script`].
#[derive(Debug, Clone)]
pub struct QuickJsCodemodeOutput {
    pub ok: bool,
    pub value: Option<Value>,
    pub logs: Vec<String>,
    pub tool_calls: Vec<String>,
    pub error: Option<String>,
}

/// Callback that executes one approved tool inside the QuickJS host bridge.
#[async_trait]
pub trait QuickJsToolDispatcher: Send + Sync {
    async fn call_tool(&self, name: &str, args: Value) -> Result<Value, String>;
}

struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Execute `request.wrapped_code` inside an isolated QuickJS VM thread with `load("__aiden_input")`
/// pre-populated and strict tool-call / timeout / memory limits.
pub async fn run_quickjs_codemode_script(
    request: QuickJsCodemodeRequest,
    dispatcher: Arc<dyn QuickJsToolDispatcher>,
) -> Result<QuickJsCodemodeOutput, String> {
    let vm_tools: Vec<VmTool> = request
        .tools
        .iter()
        .map(|tool| VmTool {
            name: tool.name.clone(),
            js_name: to_codemode_identifier(&tool.name),
            description: tool.description.chars().take(1024).collect(),
        })
        .collect();
    let start = VmStart {
        code: request.wrapped_code,
        tools: vm_tools,
        globals: Vec::new(),
        store: vec![("__aiden_input".to_owned(), request.input_json)],
        memory_limit_bytes: Some(request.memory_limit_bytes),
    };

    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<VmEvent>();
    let mut handle = start_vm(start, events_tx)?;
    // A caller that stops waiting (its task changed) stops the script too.
    let _stop = StopOnDrop(Arc::clone(&handle.stop));
    let deadline = tokio::time::sleep(Duration::from_millis(request.timeout_ms.max(1)));
    tokio::pin!(deadline);

    let mut logs: Vec<String> = Vec::new();
    let mut tool_calls: Vec<String> = Vec::new();
    let mut call_count = 0usize;
    let mut result = QuickJsCodemodeOutput {
        ok: false,
        value: None,
        logs: Vec::new(),
        tool_calls: Vec::new(),
        error: Some("Codemode check ended without a result.".to_owned()),
    };

    loop {
        let next = tokio::select! {
            biased;
            () = &mut deadline => {
                handle.stop();
                result.ok = false;
                result.error = Some(format!("Codemode check timed out after {}ms.", request.timeout_ms));
                break;
            }
            ev = events_rx.recv() => ev,
        };
        let Some(event) = next else {
            break;
        };
        match event {
            VmEvent::Output(CodemodeOutputItem::Text { text, .. }) => {
                logs.push(text);
            }
            VmEvent::Output(CodemodeOutputItem::Image { .. }) => {}
            VmEvent::Call { id, tool, name, args } => {
                if !tool {
                    drop(handle.results.send(VmResult {
                        id,
                        ok: false,
                        payload: Some(format!("Global \"{name}\" is not available in scheduled codemode checks.")),
                    }));
                    continue;
                }
                call_count += 1;
                if call_count > request.max_tool_calls {
                    drop(handle.results.send(VmResult {
                        id,
                        ok: false,
                        payload: Some(format!(
                            "Codemode check is limited to {} tool calls per run.",
                            request.max_tool_calls
                        )),
                    }));
                    continue;
                }
                tool_calls.push(name.clone());
                let parsed_args = args
                    .as_deref()
                    .and_then(|raw| aiden_json::parse(raw).ok())
                    .unwrap_or_else(|| Value::Object(aiden_json::Object::new()));
                let outcome = tokio::select! {
                    biased;
                    () = &mut deadline => {
                        handle.stop();
                        result.ok = false;
                        result.error = Some(format!("Codemode check timed out after {}ms.", request.timeout_ms));
                        break;
                    }
                    res = dispatcher.call_tool(&name, parsed_args) => res,
                };
                match outcome {
                    Ok(value) => {
                        drop(handle.results.send(VmResult {
                            id,
                            ok: true,
                            payload: Some(aiden_json::to_string(&value)),
                        }));
                    }
                    Err(err) => {
                        drop(handle.results.send(VmResult { id, ok: false, payload: Some(err) }));
                    }
                }
            }
            VmEvent::Done { ok, payload, .. } => {
                if ok {
                    let value = match payload.as_deref() {
                        Some(raw) => aiden_json::parse(raw).ok(),
                        None => None,
                    };
                    result.ok = true;
                    result.value = value;
                    result.error = None;
                } else {
                    result.ok = false;
                    result.error = Some(parse_vm_error(payload.as_deref()));
                }
                break;
            }
            VmEvent::Crash(message) => {
                result.ok = false;
                result.error = Some(message);
                break;
            }
        }
    }

    handle.stop();
    drop(handle.results);
    if let Some(thread) = handle.thread.take() {
        drop(
            tokio::task::spawn_blocking(move || {
                drop(thread.join());
            })
            .await,
        );
    }

    result.logs = logs;
    result.tool_calls = tool_calls;
    Ok(result)
}

fn parse_vm_error(payload: Option<&str>) -> String {
    let Some(raw) = payload else {
        return "Codemode check threw an error.".to_owned();
    };
    if let Ok(Value::Object(obj)) = aiden_json::parse(raw) {
        let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
        let message = obj.get("message").and_then(Value::as_str).unwrap_or("");
        if !name.is_empty() && !message.is_empty() && !message.starts_with(&format!("{name}:")) {
            return format!("{name}: {message}");
        }
        if !message.is_empty() {
            return message.to_owned();
        }
        if !name.is_empty() {
            return name.to_owned();
        }
    }
    raw.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct MockDispatcher {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl QuickJsToolDispatcher for MockDispatcher {
        async fn call_tool(&self, name: &str, args: Value) -> Result<Value, String> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let mut obj = aiden_json::Object::new();
            obj.insert("tool".to_owned(), Value::String(name.to_owned().into()));
            obj.insert("callIndex".to_owned(), Value::from(n as i64));
            obj.insert("args".to_owned(), args);
            Ok(Value::Object(obj))
        }
    }

    #[tokio::test]
    async fn executes_js_with_input_and_bridged_tool_returning_structured_result() {
        let dispatcher = Arc::new(MockDispatcher { calls: AtomicUsize::new(0) });
        let wrapped = r#"
            const input = load("__aiden_input");
            const res = await tools.github_list_issues({ repo: input.args.repo });
            console.log("checked " + res.tool);
            return {
                state: { lastCall: res.callIndex, runs: input.runs + 1 },
                wake: { prompt: "Found issue in " + input.args.repo },
                done: false
            };
        "#
        .to_owned();
        let out = run_quickjs_codemode_script(
            QuickJsCodemodeRequest {
                wrapped_code: wrapped,
                tools: vec![QuickJsCodemodeTool {
                    name: "github.list_issues".to_owned(),
                    description: "List issues".to_owned(),
                }],
                input_json: r#"{"state":null,"now":1000,"runs":2,"args":{"repo":"aiden"}}"#.to_owned(),
                timeout_ms: 5_000,
                memory_limit_bytes: 16 * 1024 * 1024,
                max_tool_calls: 10,
            },
            dispatcher.clone(),
        )
        .await
        .expect("vm runs");
        assert!(out.ok, "unexpected error: {:?}", out.error);
        assert_eq!(out.tool_calls, vec!["github.list_issues".to_owned()]);
        assert_eq!(out.logs, vec!["checked github.list_issues".to_owned()]);
        assert_eq!(dispatcher.calls.load(Ordering::SeqCst), 1);
        let val = out.value.expect("return value");
        assert_eq!(val.get("wake").and_then(|w| w.get("prompt")).and_then(Value::as_str), Some("Found issue in aiden"));
        assert_eq!(val.get("state").and_then(|s| s.get("runs")).and_then(Value::as_f64), Some(3.0));
    }

    #[tokio::test]
    async fn enforces_max_tool_calls_limit() {
        let dispatcher = Arc::new(MockDispatcher { calls: AtomicUsize::new(0) });
        let wrapped = r#"
            await tools.ping({});
            await tools.ping({});
            await tools.ping({});
            return null;
        "#
        .to_owned();
        let out = run_quickjs_codemode_script(
            QuickJsCodemodeRequest {
                wrapped_code: wrapped,
                tools: vec![QuickJsCodemodeTool { name: "ping".to_owned(), description: String::new() }],
                input_json: "{}".to_owned(),
                timeout_ms: 5_000,
                memory_limit_bytes: 16 * 1024 * 1024,
                max_tool_calls: 2,
            },
            dispatcher.clone(),
        )
        .await
        .expect("vm runs");
        assert!(!out.ok, "3rd call should fail");
        assert!(out.error.as_deref().unwrap_or("").contains("limited to 2 tool calls"), "{:?}", out.error);
        assert_eq!(dispatcher.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn enforces_wall_clock_timeout_on_infinite_loop() {
        let dispatcher = Arc::new(MockDispatcher { calls: AtomicUsize::new(0) });
        let out = run_quickjs_codemode_script(
            QuickJsCodemodeRequest {
                wrapped_code: "while (true) {}".to_owned(),
                tools: Vec::new(),
                input_json: "{}".to_owned(),
                timeout_ms: 80,
                memory_limit_bytes: 16 * 1024 * 1024,
                max_tool_calls: 5,
            },
            dispatcher,
        )
        .await
        .expect("vm runs");
        assert!(!out.ok);
        assert!(out.error.as_deref().unwrap_or("").contains("timed out"), "{:?}", out.error);
    }
}
