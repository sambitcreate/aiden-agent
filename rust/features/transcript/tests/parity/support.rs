//! Shared fixtures: a fake host mounted under the real transcript view, with the TS tests'
//! builders for messages and timelines.

use aiden_feature_transcript::fakes::FakeHost;
use aiden_protocol::{ChatMessage, GenerationTimeline};
use aiden_rune_test::Harness;
use rune::{Cx, El};
use serde_json::{Value, json};

pub type H = Harness<FakeHost>;

pub fn view(s: &FakeHost, cx: &mut Cx<FakeHost>) -> El {
    aiden_feature_transcript::view(s, cx)
}

/// Mounts `host` (synced first, as the app does) in a tall window so every row lays out.
pub fn mount(mut host: FakeHost) -> H {
    aiden_feature_transcript::sync(&mut host);
    let dark = host.dark;
    let mut h = Harness::mount(host, view, (900.0, 3000.0), dark);
    h.update(|_, _| {});
    h
}

/// Changes the snapshot (or anything the host holds) and syncs, as a store update does.
pub fn change(h: &mut H, f: impl FnOnce(&mut FakeHost)) {
    h.update(|s, _| {
        f(s);
        aiden_feature_transcript::sync(s);
    });
}

/// Lets `ms` pass on the host clock and the frame clock, syncing at the end.
pub fn wait(h: &mut H, ms: f64) {
    h.update(|s, _| {
        s.now += ms;
        aiden_feature_transcript::sync(s);
    });
    h.advance(ms);
    h.update(|s, _| {
        aiden_feature_transcript::sync(s);
    });
}

pub fn messages(value: Value) -> Vec<ChatMessage> {
    FakeHost::messages(value)
}

pub fn timeline(value: Value) -> GenerationTimeline {
    serde_json::from_value(value).expect("timeline")
}

/// A host for `chat-1` with `messages`.
pub fn host(value: Value) -> FakeHost {
    FakeHost::new("chat-1", messages(value))
}

/// `step(order, toolName, status, extra)` from `activity-feed.test.tsx`.
pub fn tool(order: u32, tool_name: &str, status: &str, extra: Value) -> Value {
    let mut step = json!({
        "id": format!("tool-{}", order + 1),
        "order": order,
        "kind": "tool",
        "toolCallId": format!("call-{}", order + 1),
        "toolName": tool_name,
        "label": tool_name,
        "status": status,
        "startedAt": order,
        "updatedAt": order,
    });
    if let (Some(s), Some(e)) = (step.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            s.insert(k.clone(), v.clone());
        }
    }
    step
}

/// `timeline(status, steps, extra)` from `activity-feed.test.tsx`.
pub fn timeline_of(status: &str, steps: Vec<Value>, extra: Value) -> GenerationTimeline {
    let mut t =
        json!({ "version": 3, "generationId": "generation-1", "status": status, "startedAt": 1, "steps": steps });
    if status != "running" {
        t["finishedAt"] = json!(2);
    }
    if let (Some(o), Some(e)) = (t.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    timeline(t)
}

pub fn clean(t: &str) -> String {
    t.chars().filter(|c| !('\u{2066}'..='\u{2069}').contains(c)).collect()
}

/// Every text a live element shows, in layout order.
pub fn texts(h: &H) -> Vec<String> {
    h.elements().into_iter().filter(|e| !e.inert && !e.exiting).filter_map(|e| e.text).map(|t| clean(&t)).collect()
}

/// All shown text joined with newlines (the TS tests' `textContent` / markup).
pub fn all_text(h: &H) -> String {
    texts(h).join("\n")
}

/// Visible text: live, not inert, and not faded to nothing (opacity is the element's own).
pub fn visible_text(h: &H) -> String {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.opacity > 0.01)
        .filter_map(|e| e.text)
        .map(|t| clean(&t))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Accessible nodes (`tree()`), as `(role, name, states)`.
pub fn nodes(h: &H) -> Vec<(String, String, Vec<String>)> {
    h.tree()
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| {
            let states = n["states"]
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            (n["role"].as_str().unwrap_or("").to_owned(), n["name"].as_str().map(clean).unwrap_or_default(), states)
        })
        .collect()
}

/// How many accessible nodes have `role` and `name`.
pub fn count(h: &H, role: &str, name: &str) -> usize {
    nodes(h).iter().filter(|(r, n, _)| r == role && n == name).count()
}

/// Whether the first node with `role` and `name` has `state`.
pub fn has_state(h: &H, role: &str, name: &str, state: &str) -> bool {
    nodes(h).iter().find(|(r, n, _)| r == role && n == name).is_some_and(|(_, _, s)| s.iter().any(|x| x == state))
}

/// The top edge of the first live element whose text contains `needle`.
pub fn top_of(h: &H, needle: &str) -> f32 {
    h.elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting)
        .find(|e| {
            e.text.as_deref().is_some_and(|t| clean(t).contains(needle))
                || e.label.as_deref().is_some_and(|t| t.contains(needle))
        })
        .unwrap_or_else(|| panic!("no element shows {needle:?}"))
        .rect[1]
}

/// Presses the first button named `name`.
pub fn press(h: &mut H, name: &str) {
    let n = h.by_role("button", name).unwrap_or_else(|| panic!("no button {name}"));
    h.click_node(&n);
}
