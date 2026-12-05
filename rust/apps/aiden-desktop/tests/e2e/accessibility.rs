//! port-of: tests/e2e/accessibility.spec.ts
//!
//! The axe gate becomes the checks the accessibility tree can answer (every control, field and
//! image has a name; landmarks are named), and each surface's tree is compared with its golden
//! in `rust/parity/reference/desktop/a11y/`. A missing golden fails the test; set
//! `AIDEN_BLESS_GOLDENS=1` to write (or rewrite) them. The confirm dialog runs through the kernel's
//! `chat.delete` command (the command palette is not in v0.1). The model picker, command palette
//! and browser grab chip steps, and the composer details features/composer does not emit yet, are
//! listed in the desktop ledger entry's `reason` (the entry is `partial`).

use std::path::PathBuf;

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_keymap::CommandId;
use serde_json::Value;

/// Roles whose nodes need an accessible name (axe `button-name`, `link-name`, `image-alt`,
/// `label`, `aria-input-field-name`, `aria-toggle-field-name`).
const NAMED_ROLES: [&str; 13] = [
    "button",
    "link",
    "menuitem",
    "menuitemradio",
    "menuitemcheckbox",
    "textbox",
    "searchbox",
    "radio",
    "checkbox",
    "switch",
    "tab",
    "img",
    "option",
];
/// Landmarks that must be named when the page has more than one of them.
const LANDMARKS: [&str; 3] = ["navigation", "region", "dialog"];

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../parity/reference/desktop/a11y")
}

fn name_of(node: &Value) -> &str {
    node.get("name").and_then(Value::as_str).unwrap_or("")
}

fn role_of(node: &Value) -> &str {
    node.get("role").and_then(Value::as_str).unwrap_or("")
}

/// `auditAccessibility(page, { surface })`: the problems on this surface.
fn audit(app: &AppHarness, surface: &str) -> Vec<String> {
    let tree = app.h.tree();
    let nodes = tree.as_array().cloned().unwrap_or_default();
    let mut problems = Vec::new();
    for node in &nodes {
        let role = role_of(node);
        if NAMED_ROLES.contains(&role) && name_of(node).trim().is_empty() {
            problems.push(format!("{surface}: a {role} has no accessible name"));
        }
        if LANDMARKS.contains(&role) && name_of(node).trim().is_empty() {
            problems.push(format!("{surface}: a {role} landmark has no name"));
        }
    }
    problems
}

/// The surface's tree with volatile parts removed: focus, live toasts and the status lines
/// around them.
fn stable_tree(app: &AppHarness) -> Value {
    let toasts = app.state().live_toasts();
    let nodes: Vec<Value> = app
        .h
        .tree()
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| !toasts.iter().any(|t| name_of(n) == t))
        .map(|n| {
            let mut n = n.clone();
            if let Some(o) = n.as_object_mut() {
                o.remove("focused");
            }
            n
        })
        .collect();
    Value::Array(nodes)
}

/// Compares the surface's tree with its golden. A missing golden fails unless
/// `AIDEN_BLESS_GOLDENS` is set, which (re)writes it.
#[track_caller]
fn assert_golden(app: &AppHarness, surface: &str) {
    let actual = stable_tree(app);
    let text = serde_json::to_string_pretty(&actual).expect("tree json") + "\n";
    assert!(!text.contains(app.root().to_string_lossy().as_ref()), "{surface}: the tree exposes a profile path");
    let path = golden_dir().join(format!("{surface}.json"));
    if aiden_core::EnvSnapshot::capture(["AIDEN_BLESS_GOLDENS"]).get("AIDEN_BLESS_GOLDENS").is_some() {
        std::fs::create_dir_all(golden_dir()).expect("golden dir");
        std::fs::write(&path, text).expect("golden written");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{surface}: no golden at {} (run with AIDEN_BLESS_GOLDENS=1)", path.display()));
    assert_eq!(text, expected, "{surface}: the accessibility tree changed ({})", path.display());
}

fn contains_in_order(app: &AppHarness, expected: &[(&str, &str)]) {
    let tree = app.h.tree();
    let nodes = tree.as_array().cloned().unwrap_or_default();
    let mut at = 0;
    for (role, name) in expected {
        let found = nodes[at..].iter().position(|n| {
            role_of(n) == *role
                && (name.is_empty()
                    || name.ends_with('*') && name_of(n).starts_with(&name[..name.len() - 1])
                    || name_of(n) == *name)
        });
        let Some(offset) = found else { panic!("missing {role} \"{name}\" after node {at}: {tree}") };
        at += offset + 1;
    }
}

/// ts: core surfaces pass the WCAG A/AA axe gate and keep their accessible structure
#[test]
fn core_surfaces_pass_the_wcag_a_aa_axe_gate_and_keep_their_accessible_structure() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.wait_for_toasts_to_clear();
    let mut problems = Vec::new();

    // main chat window with the composer
    problems.extend(audit(&app, "chat window"));
    contains_in_order(
        &app,
        &[
            ("main", ""),
            ("region", "Conversation"),
            ("textbox", "Message"),
            ("button", "Attach files or images"),
            ("button", "Selected model: *"),
            ("button", "Send message"),
        ],
    );
    assert_golden(&app, "chat-window");

    // settings: Providers and Appearance
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    app.click_button("Providers");
    app.wait_until("Your connections", |a| a.role("heading", "Your connections").is_some());
    problems.extend(audit(&app, "settings providers"));
    contains_in_order(
        &app,
        &[
            ("navigation", "Settings"),
            ("button", "Providers"),
            ("button", "Appearance"),
            ("heading", "Providers"),
            ("heading", "Your connections"),
            ("button", "Connect another AI"),
        ],
    );
    assert_golden(&app, "settings-providers");

    app.click_button("Appearance");
    app.wait_until("Themes", |a| a.role("radiogroup", "Themes").is_some());
    problems.extend(audit(&app, "settings appearance"));
    contains_in_order(
        &app,
        &[
            ("heading", "Theme"),
            ("radiogroup", "Theme mode"),
            ("radio", "System"),
            ("radio", "Light"),
            ("radio", "Dark"),
            ("radiogroup", "Themes"),
            ("radio", "Aiden"),
        ],
    );
    assert!(app.has_state("radio", "System", "checked"));
    assert!(app.has_state("radio", "Aiden", "checked"));
    assert_golden(&app, "settings-appearance");

    // confirm dialog
    app.click_button("Back to app");
    app.send("Audit me");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    assert!(app.has_text("Audit me"));
    app.h.update(|s, tx| {
        let kernel = s.kernel.clone();
        assert!(kernel.commands.dispatch(CommandId::ChatDelete, s, tx), "chat.delete ran");
    });
    app.wait_until("Delete this chat?", |a| a.role("alertdialog", "Delete this chat?").is_some());
    problems.extend(audit(&app, "confirm dialog"));
    contains_in_order(
        &app,
        &[
            ("alertdialog", "Delete this chat?"),
            ("heading", "Delete this chat?"),
            ("button", "Cancel"),
            ("button", "Delete"),
        ],
    );
    app.press("Escape");
    app.wait_until("the confirm dialog closes", |a| a.role("alertdialog", "Delete this chat?").is_none());
    assert!(app.has_text("Audit me"), "Escape keeps the chat");
    assert!(app.state().open_chat_id().is_some(), "Escape keeps the chat open");

    assert!(problems.is_empty(), "accessibility problems:\n{}", problems.join("\n"));
}
