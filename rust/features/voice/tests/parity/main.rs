//! 1:1 Rune UI parity tests for `aiden-feature-voice`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod composer_dictation;
mod dictation_dictionary_settings;
mod dictation_history_settings;
mod dictation_shortcut_settings;
mod dictation_vocabulary_settings;
mod gemini_voice_setup;
pub mod local_voice_settings;
mod model_manager_view;
mod pill_copied_notice;
mod pill_error_notice;
mod tts_settings;
mod voice_models;
mod voice_settings;

use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::{Motion, Pal, Type};

pub fn test_look() -> (Pal, Type) {
    (Pal::fallback(Scheme::Dark), Type::at(14.0, 13.0))
}

pub fn motion() -> Motion {
    Motion::new(false)
}

/// The save banner the host draws over a section whose save failed.
pub fn save_banner(failure: Option<&'static str>) -> Option<rune::El> {
    use aiden_ui::components::save_banner::{DISMISS_LABEL, SaveBanner, settings_save_banner};
    let (p, t) = test_look();
    let banner = SaveBanner {
        title: "Changes could not be saved",
        error: failure?,
        can_retry: true,
        retrying: false,
        mb: 0.0,
        dismiss_label: DISMISS_LABEL,
    };
    Some(settings_save_banner("save-banner", &banner, |_: &mut (), _| {}, |_: &mut (), _| {}, &p, &t))
}

/// `summary.closest("details").open`.
pub fn fold_open<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "expanded")
}

pub fn has_text<S: 'static>(h: &Harness<S>, needle: &str) -> bool {
    h.elements().iter().any(|e| {
        e.text.as_deref().is_some_and(|t| t.contains(needle)) || e.label.as_deref().is_some_and(|t| t.contains(needle))
    })
}

pub fn click_key<S: 'static>(h: &mut Harness<S>, key: &str) {
    assert!(h.click(key), "clickable element {key:?} not found");
    h.settle();
}

pub fn is_disabled<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    h.by_key(key).is_some_and(|n| !n.info.focusable || n.info.opacity < 0.9)
}

/// The AccessKit states (`checked`, `selected`, `disabled`, …) of the node keyed `key`.
pub fn states<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
    let suffix = format!("/{key}");
    let mut stack = vec![h.a11y()];
    while let Some(node) = stack.pop() {
        if node.get("key").and_then(|k| k.as_str()).is_some_and(|k| k == key || k.ends_with(&suffix)) {
            return node
                .get("states")
                .and_then(|s| s.as_array())
                .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
        }
        if let Some(children) = node.get("children").and_then(|c| c.as_array()) {
            stack.extend(children.iter().cloned());
        }
    }
    Vec::new()
}

/// Whether the node keyed `key` is checked (`aria-checked="true"`).
pub fn is_checked<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "checked")
}

/// ARIA `aria-busy` of the element keyed `key` (the JSON dump leaves it out).
pub fn busy<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    let suffix = format!("/{key}");
    let tree = h.rt.accessibility_tree();
    tree.nodes
        .iter()
        .find(|(_, n)| n.author_id().is_some_and(|a| a == key || a.ends_with(&suffix)))
        .is_some_and(|(_, n)| n.is_busy())
}

/// Every string the a11y node keyed `key` and its descendants expose (`textContent`).
pub fn text_content<S: 'static>(h: &Harness<S>, key: &str) -> Option<String> {
    let suffix = format!("/{key}");
    let mut stack = vec![h.a11y()];
    while let Some(node) = stack.pop() {
        if node.get("key").and_then(|k| k.as_str()).is_some_and(|k| k == key || k.ends_with(&suffix)) {
            let mut out = String::new();
            let mut inner = vec![node];
            while let Some(n) = inner.pop() {
                for field in ["name", "label", "text", "value"] {
                    if let Some(s) = n.get(field).and_then(|v| v.as_str()) {
                        out.push_str(s);
                        out.push(' ');
                    }
                }
                if let Some(children) = n.get("children").and_then(|c| c.as_array()) {
                    inner.extend(children.iter().cloned());
                }
            }
            return Some(out);
        }
        if let Some(children) = node.get("children").and_then(|c| c.as_array()) {
            stack.extend(children.iter().cloned());
        }
    }
    None
}
