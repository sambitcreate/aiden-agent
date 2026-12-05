//! Ports main/services/side-by-side-tools.ts
//!
//! Which tool calls may run side by side, and the policy that shares a few
//! slots between them and marks every other tool sequential.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, Weak};

use aiden_approvals::coordinator::AbortSignal;
use aiden_json::Value;

use crate::seam::{ExecutionMode, ToolError, ToolSpec};

const SIDE_BY_SIDE_BUILT_IN_TOOLS: [&str; 6] = ["read_file", "list_dir", "glob", "grep", "web_search", "web_fetch"];

/// `MAX_SIDE_BY_SIDE_TOOL_CALLS`.
pub const MAX_SIDE_BY_SIDE_TOOL_CALLS: usize = 4;

fn plain_object_with<'a>(value: &'a Value, allowed: &[&str]) -> Option<&'a aiden_json::Object> {
    let object = value.as_object()?;
    object.keys().all(|key| allowed.contains(&key.as_str())).then_some(object)
}

/// `classifySubagentMcpToolV2(...)?.effect === "read"`: only a well-formed
/// declaration of `readOnlyHint: true` with a task support of forbidden or optional.
pub fn mcp_tool_reads_only(annotations: &Value, execution: Option<&Value>) -> bool {
    let Some(hints) = plain_object_with(
        annotations,
        &["title", "readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"],
    ) else {
        return false;
    };
    let task_support = match execution {
        None => None,
        Some(value) => match plain_object_with(value, &["taskSupport"]) {
            Some(object) => object.get("taskSupport"),
            None => return false,
        },
    };
    for hint in ["readOnlyHint", "destructiveHint", "idempotentHint", "openWorldHint"] {
        if hints.get(hint).is_some_and(|v| v.as_bool().is_none()) {
            return false;
        }
    }
    if hints.get("title").is_some_and(|v| v.as_str().is_none()) {
        return false;
    }
    match task_support.map(|v| v.as_str()) {
        None | Some(Some("forbidden" | "optional")) => {}
        _ => return false,
    }
    hints.get("readOnlyHint") == Some(&Value::Bool(true))
}

/// `runsSideBySide`.
pub fn runs_side_by_side(tool: &ToolSpec) -> bool {
    if tool.execution_mode == Some(ExecutionMode::Sequential) {
        return false;
    }
    if let Some(mcp) = &tool.mcp {
        return mcp.descriptor.as_ref().is_some_and(|d| mcp_tool_reads_only(&d.annotations, d.execution.as_ref()));
    }
    SIDE_BY_SIDE_BUILT_IN_TOOLS.contains(&tool.name.as_str())
}

#[derive(Default)]
struct SlotState {
    active: usize,
    queue: VecDeque<u64>,
    granted: HashSet<u64>,
    next: u64,
}

/// `ToolCallSlots`: a few calls at once; a waiting call can be stopped.
pub struct ToolCallSlots {
    limit: usize,
    state: Mutex<SlotState>,
    ready: Condvar,
}

impl ToolCallSlots {
    /// Slots for `limit` calls.
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self { limit, state: Mutex::new(SlotState::default()), ready: Condvar::new() })
    }

    fn acquire(self: &Arc<Self>, signal: Option<&AbortSignal>) -> Result<(), ToolError> {
        let mut state = self.state.lock().map_err(|_| ToolError::new("Tool slots are unavailable."))?;
        if state.active < self.limit {
            state.active += 1;
            return Ok(());
        }
        let ticket = state.next;
        state.next += 1;
        state.queue.push_back(ticket);
        let listener = signal.map(|signal| {
            let slots = Arc::downgrade(self);
            signal.add_listener(move || {
                if let Some(slots) = slots.upgrade() {
                    let _guard = slots.state.lock();
                    slots.ready.notify_all();
                }
            })
        });
        let outcome = loop {
            if state.granted.remove(&ticket) {
                break Ok(());
            }
            if signal.is_some_and(AbortSignal::aborted) {
                state.queue.retain(|t| *t != ticket);
                break Err(ToolError::aborted());
            }
            state = match self.ready.wait(state) {
                Ok(state) => state,
                Err(_) => return Err(ToolError::new("Tool slots are unavailable.")),
            };
        };
        drop(state);
        if let (Some(signal), Some(id)) = (signal, listener) {
            signal.remove_listener(id);
        }
        outcome
    }

    fn release(&self) {
        if let Ok(mut state) = self.state.lock() {
            match state.queue.pop_front() {
                Some(next) => {
                    state.granted.insert(next);
                    self.ready.notify_all();
                }
                None => state.active = state.active.saturating_sub(1),
            }
        }
    }

    /// Runs `operation` in a slot.
    pub fn run<T>(
        self: &Arc<Self>,
        signal: Option<&AbortSignal>,
        operation: impl FnOnce() -> Result<T, ToolError>,
    ) -> Result<T, ToolError> {
        self.acquire(signal)?;
        struct Release<'a>(&'a ToolCallSlots);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.release();
            }
        }
        let _release = Release(self);
        operation()
    }
}

/// `createSideBySideToolPolicy`: one copy per tool; reads share the slots, the rest run sequentially.
pub struct SideBySidePolicy {
    slots: Arc<ToolCallSlots>,
    copies: Mutex<Vec<(Weak<ToolSpec>, Arc<ToolSpec>)>>,
    produced: Mutex<Vec<Weak<ToolSpec>>>,
}

impl SideBySidePolicy {
    /// A policy with `limit` shared slots.
    pub fn new(limit: usize) -> Self {
        Self { slots: ToolCallSlots::new(limit), copies: Mutex::new(Vec::new()), produced: Mutex::new(Vec::new()) }
    }

    fn copy_of(&self, tool: &Arc<ToolSpec>) -> Arc<ToolSpec> {
        let mut copy = ToolSpec::clone(tool);
        if runs_side_by_side(tool) {
            let inner = Arc::clone(tool);
            let slots = Arc::clone(&self.slots);
            copy.execute = Arc::new(move |call, signal| slots.run(signal, || inner.call(call, signal)));
            Arc::new(copy)
        } else if tool.execution_mode == Some(ExecutionMode::Sequential) {
            Arc::clone(tool)
        } else {
            copy.execution_mode = Some(ExecutionMode::Sequential);
            Arc::new(copy)
        }
    }

    /// The policy's tools for one request.
    pub fn apply(&self, tools: &[Arc<ToolSpec>]) -> Vec<Arc<ToolSpec>> {
        let (Ok(mut copies), Ok(mut produced)) = (self.copies.lock(), self.produced.lock()) else {
            return tools.to_vec();
        };
        copies.retain(|(original, _)| original.strong_count() > 0);
        produced.retain(|copy| copy.strong_count() > 0);
        tools
            .iter()
            .map(|tool| {
                if produced.iter().any(|p| std::ptr::eq(p.as_ptr(), Arc::as_ptr(tool))) {
                    return Arc::clone(tool);
                }
                if let Some((_, copy)) = copies.iter().find(|(o, _)| std::ptr::eq(o.as_ptr(), Arc::as_ptr(tool))) {
                    return Arc::clone(copy);
                }
                let copy = self.copy_of(tool);
                copies.push((Arc::downgrade(tool), Arc::clone(&copy)));
                produced.push(Arc::downgrade(&copy));
                copy
            })
            .collect()
    }
}

impl Default for SideBySidePolicy {
    fn default() -> Self {
        Self::new(MAX_SIDE_BY_SIDE_TOOL_CALLS)
    }
}
