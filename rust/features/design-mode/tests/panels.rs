//! Ported TS UI parity tests for `aiden-feature-design-mode::panels` (Wave I3).

mod panels {
    use aiden_rune_test::Harness;
    use aiden_theme::Scheme;
    use aiden_ui::{Motion, Pal, Type};

    pub mod component_card_picker;
    pub mod design_canvas_region;
    pub mod design_consistency_panel;
    pub mod design_element_chips;
    pub mod design_find;
    pub mod design_layout;
    pub mod design_side_panel_arrange;
    pub mod design_side_panel_layers;
    pub mod design_toolbar;
    pub mod design_tweaks_panel;
    pub mod reorder_draft;
    pub mod side_panel_tabs;

    pub fn pal() -> Pal {
        Pal::fallback(Scheme::Light)
    }

    pub fn typo() -> Type {
        Type::at(14.0, 13.0)
    }

    pub fn motion() -> Motion {
        Motion::new(true)
    }

    /// Whether `key` appears anywhere in the AccessKit accessibility tree.
    pub fn a11y_contains_key<S: 'static>(h: &Harness<S>, key: &str) -> bool {
        fn walk(v: &serde_json::Value, key: &str) -> bool {
            if let Some(k) = v.get("key").and_then(|s| s.as_str())
                && (k == key || k.ends_with(&format!("/{key}")))
            {
                return true;
            }
            if let Some(children) = v.get("children").and_then(|c| c.as_array()) {
                for ch in children {
                    if walk(ch, key) {
                        return true;
                    }
                }
            }
            false
        }
        walk(&h.a11y(), key)
    }

    /// All non-inert texts inside the subtree rooted at element with key `key`.
    pub fn subtree_texts<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
        let Some(root) = h.by_key(key) else {
            return Vec::new();
        };
        let prefix = format!("{}/", root.info.path);
        h.elements()
            .into_iter()
            .filter(|e| !e.inert && (e.path == root.info.path || e.path.starts_with(&prefix)))
            .filter_map(|e| e.text)
            .filter(|t| !t.is_empty())
            .collect()
    }

    /// All non-inert elements inside the subtree rooted at `key` matching `role`.
    pub fn subtree_by_role<S: 'static>(h: &Harness<S>, key: &str, role: &str) -> Vec<aiden_rune_test::Node> {
        let Some(root) = h.by_key(key) else {
            return Vec::new();
        };
        let prefix = format!("{}/", root.info.path);
        h.elements()
            .into_iter()
            .filter(|e| !e.inert && e.role == role && (e.path == root.info.path || e.path.starts_with(&prefix)))
            .map(|info| aiden_rune_test::Node { info })
            .collect()
    }

    /// Find an AccessKit JSON node by its element key and return its `states` array.
    pub fn key_states<S: 'static>(h: &Harness<S>, key: &str) -> Vec<String> {
        fn walk(v: &serde_json::Value, key: &str) -> Option<Vec<String>> {
            if let Some(k) = v.get("key").and_then(serde_json::Value::as_str)
                && (k == key || k.ends_with(&format!("/{key}")))
            {
                let states = v
                    .get("states")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect();
                return Some(states);
            }
            for child in v.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
                if let Some(found) = walk(child, key) {
                    return Some(found);
                }
            }
            None
        }
        walk(&h.a11y(), key).unwrap_or_default()
    }

    /// Find an AccessKit JSON node by `key` and return its tooltip / description if present.
    pub fn key_help<S: 'static>(h: &Harness<S>, key: &str) -> Option<String> {
        fn walk(v: &serde_json::Value, key: &str) -> Option<String> {
            if let Some(k) = v.get("key").and_then(serde_json::Value::as_str)
                && (k == key || k.ends_with(&format!("/{key}")))
            {
                return v
                    .get("description")
                    .or_else(|| v.get("tooltip"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
            }
            for child in v.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
                if let Some(found) = walk(child, key) {
                    return Some(found);
                }
            }
            None
        }
        walk(&h.a11y(), key)
    }

    /// Check if `key` is currently inside a subtree rooted at `ancestor_key`.
    pub fn is_inside_subtree<S: 'static>(h: &Harness<S>, ancestor_key: &str, child_key: &str) -> bool {
        let (Some(anc), Some(ch)) = (h.by_key(ancestor_key), h.by_key(child_key)) else {
            return false;
        };
        ch.info.path == anc.info.path || ch.info.path.starts_with(&format!("{}/", anc.info.path))
    }
}
