//! Shared helpers: TS object literals go through JSON into the Rust types.

use aiden_approvals::gate::{GateAction, GateContext, GateDecision, plan_action_gate};
use aiden_json::Value;

/// `{ ...base, ...extra }` over two JSON objects.
pub fn merge(base: &Value, extra: &Value) -> Value {
    let mut out = base.clone();
    if let (Some(target), Some(source)) = (out.as_object_mut(), extra.as_object()) {
        for (key, value) in source.iter() {
            target.insert(key.clone(), value.clone());
        }
    }
    out
}

pub fn ctx(value: &Value) -> GateContext {
    aiden_json::from_value_ref(value).expect("gate context")
}

pub fn act(value: &Value) -> GateAction {
    aiden_json::from_value_ref(value).expect("gate action")
}

/// `planActionGate(context, action)` as the JSON object TS returns.
pub fn gate(context: &Value, action: &Value) -> Value {
    aiden_json::to_value(&plan_action_gate(&ctx(context), &act(action))).expect("decision")
}

pub fn decision(context: &Value, action: &Value) -> GateDecision {
    plan_action_gate(&ctx(context), &act(action))
}
