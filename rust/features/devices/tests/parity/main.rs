//! Ported TS parity tests for `aiden-feature-devices`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::field_reassign_with_default, reason = "tests")]

use aiden_rune_test::Harness as InnerHarness;
use rune::{Cx, El};
use serde_json::Value;

pub struct TestHarness<S: 'static> {
    inner: InnerHarness<S>,
}

impl<S: 'static> TestHarness<S> {
    pub fn new(state: S, view: fn(&S, &mut Cx<S>) -> El) -> Self {
        Self { inner: InnerHarness::mount(state, view, (900.0, 760.0), false) }
    }

    pub fn render(&mut self) {
        self.inner.settle();
    }

    pub fn state(&self) -> &S {
        self.inner.state()
    }

    pub fn mutate(&mut self, f: impl FnOnce(&mut S)) {
        self.inner.update(|s, _tx| f(s));
    }

    pub fn text(&self) -> String {
        let mut out = Vec::new();
        collect_strings(&self.inner.tree(), &mut out);
        collect_strings(&self.inner.a11y(), &mut out);
        out.join("\n")
    }

    pub fn find_label(&self, label: &str) -> Option<aiden_rune_test::Node> {
        self.inner.by_label(label)
    }

    pub fn click_label(&mut self, label: &str) -> bool {
        let Some(node) = self.inner.by_label(label) else {
            return false;
        };
        self.inner.click_node(&node);
        self.inner.settle();
        true
    }

    pub fn click_key(&mut self, key: &str) -> bool {
        let ok = self.inner.click(key);
        self.inner.settle();
        ok
    }
}

fn collect_strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                if matches!(k.as_str(), "text" | "name" | "label" | "value")
                    && let Some(s) = val.as_str()
                    && !s.is_empty()
                {
                    out.push(s.to_owned());
                } else {
                    collect_strings(val, out);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_strings(item, out);
            }
        }
        _ => {}
    }
}

mod device_features;
mod device_host_diagnostics;
mod device_mini_player;
mod device_tools_panel;
mod devices_panel;
mod simulator_settings;
mod simulator_ssh_hosts;
