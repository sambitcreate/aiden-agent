//! port-of: tests/e2e/accessibility.spec.ts
//!
//! The axe gate becomes the checks the accessibility tree can answer (every control, field and
//! image has a name; landmarks are named), and each surface's tree is compared with the React
//! `tree.json` w1-reference-shots captured for the `aiden-<scheme>-14-<size>` variants through
//! `aiden_rune_test::golden::assert_scene_tree`. When a React reference is missing the old Rust-owned
//! snapshot in `rust/parity/reference/desktop/a11y/` is the fallback. The confirm dialog runs
//! through the kernel's `chat.delete` command (the command palette is not in v0.1). The command
//! palette (8.2), browser grab chip (8.2 browser) and Settings Agent Slider editor (not an 8.1(5)
//! page) steps are later surfaces, named in the desktop ledger entry's reason.

mod focus_rings;

use std::path::PathBuf;

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options};
use aiden_keymap::CommandId;
use serde_json::Value;

/// Roles whose nodes need an accessible name (axe `button-name`, `link-name`, `image-alt`,
/// `label`, `aria-input-field-name`, `aria-toggle-field-name`), in the Rune role spelling and the
/// AccessKit spelling the accessibility tree reports (`radio-button`, `text-input`, ...).
const NAMED_ROLES: [&str; 25] = [
    "button",
    "link",
    "menuitem",
    "menu-item",
    "menuitemradio",
    "menu-item-radio",
    "menuitemcheckbox",
    "menu-item-check-box",
    "textbox",
    "text-input",
    "multiline-text-input",
    "searchbox",
    "search-input",
    "radio",
    "radio-button",
    "checkbox",
    "check-box",
    "switch",
    "tab",
    "img",
    "image",
    "option",
    "list-box-option",
    "combobox",
    "combo-box",
];
/// Landmarks that must be named when the page has more than one of them.
const LANDMARKS: [&str; 5] = ["navigation", "region", "dialog", "alertdialog", "alert-dialog"];

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../parity/reference/desktop/a11y")
}

/// The React reference variant for the surfaces this gate mounts (light, 14 px font, 1280x800).
fn react_reference(surface: &str) -> PathBuf {
    aiden_rune_test::golden::story_reference_dir("desktop", surface, "aiden-light-14-1280x800")
}

fn name_of(node: &Value) -> &str {
    node.get("name").and_then(Value::as_str).unwrap_or("")
}

fn role_of(node: &Value) -> &str {
    node.get("role").and_then(Value::as_str).unwrap_or("")
}

/// The AccessKit tree in document order: what axe and assistive tech read (`a11y_hidden`
/// elements are left out and `labelled_by` names are resolved, unlike `Harness::tree`).
fn a11y_nodes(app: &AppHarness) -> Vec<Value> {
    fn walk(node: &Value, out: &mut Vec<Value>) {
        let mut own = node.clone();
        if let Some(o) = own.as_object_mut() {
            o.remove("children");
        }
        out.push(own);
        for child in node.get("children").and_then(Value::as_array).into_iter().flatten() {
            walk(child, out);
        }
    }
    let mut out = Vec::new();
    walk(&app.h.a11y(), &mut out);
    out
}

/// `auditAccessibility(page, { surface })`: the problems on this surface.
fn audit(app: &AppHarness, surface: &str) -> Vec<String> {
    let nodes = a11y_nodes(app);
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

/// Compares the surface's tree with the React reference (or, when that has not been captured, the
/// Rust-owned snapshot next to the test) but for the rows its `accepted.json` names, collecting a failure so one wrong surface still reports
/// the others (the TS test collects `problems` the same way).
#[track_caller]
fn assert_golden(app: &AppHarness, surface: &str, problems: &mut Vec<String>) {
    let actual = stable_tree(app);
    let text = serde_json::to_string_pretty(&actual).expect("tree json") + "\n";
    assert!(!text.contains(app.root().to_string_lossy().as_ref()), "{surface}: the tree exposes a profile path");
    let fallback_path = golden_dir().join(format!("{surface}.json"));
    let fallback = std::fs::read_to_string(&fallback_path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let reference = react_reference(surface);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        aiden_rune_test::golden::assert_scene_tree(actual, surface, &reference, &fallback);
    }));
    if let Err(payload) = outcome {
        let message = payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_else(|| "the accessibility tree differs".to_owned());
        problems.push(format!("{surface}: {message}"));
    }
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

/// The focused node's role and name (`toBeFocused()`).
fn focused(app: &AppHarness) -> Option<(String, String)> {
    let tree = app.h.tree();
    tree.as_array()?
        .iter()
        .find(|n| n.get("focused").and_then(Value::as_bool) == Some(true))
        .map(|n| (role_of(n).to_owned(), name_of(n).to_owned()))
}

fn is_focused(app: &AppHarness, role: &str, name: &str) -> bool {
    focused(app).is_some_and(|(r, n)| r == role && n == name)
}

/// ts: core surfaces pass the WCAG A/AA axe gate and keep their accessible structure
#[test]
fn core_surfaces_pass_the_wcag_a_aa_axe_gate_and_keep_their_accessible_structure() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    // The React reference stories use `/Users/me/Aiden` as the workspace folder, so the composer
    // chip shows the folder's name ("Aiden") while the sidebar row shows the workspace name. Point
    // the seeded workspace at a folder with the same last segment (`workspace-path-display`).
    let folder = app.workspace_dir().to_path_buf();
    let fixture_folder = folder.parent().expect("a profile root").join("Aiden");
    std::fs::create_dir_all(&fixture_folder).expect("the fixture folder");
    // The profile splits config.json into the portable root at launch; rewrite wherever it lives.
    for config_path in [app.paths().user_data.join("config.json"), app.paths().config_dir.join("config.json")] {
        let Ok(config) = std::fs::read_to_string(&config_path) else { continue };
        let config = config
            .replace(&folder.to_string_lossy().to_string(), &fixture_folder.to_string_lossy())
            // The story's workspace is `permission: "ask"`, so no approvals chip is shown.
            .replace("\"permission\": \"full\"", "\"permission\": \"ask\"");
        // The story's settings hold no Agent Slider (`settings:get` answers none), while
        // onboarding's provider step seeds one (`seedAgentSliderForModel`); the composer seeds
        // it again when its popover first opens, as below.
        let mut config: aiden_json::Value = serde_json::from_str(&config).expect("the fixture config is JSON");
        if let Some(root) = config.as_object_mut() {
            root.remove("agentSlider");
        }
        std::fs::write(&config_path, serde_json::to_string_pretty(&config).expect("the fixture config"))
            .expect("the fixture config");
    }
    // The config store keeps the document it loaded, so the fixture data is applied by a
    // relaunch (the fixture's own start path).
    let mut app = app.relaunch();
    assert_eq!(
        app.state().workspaces.first().and_then(|w| w.folder_path.clone()),
        Some(fixture_folder.to_string_lossy().into_owned()),
        "the fixture workspace folder"
    );
    app.h.update(|s, _| {
        // The React story seeds `crypto.randomUUID` (fixture `seededUuids`), so its new chat's
        // draft id is the first seeded id; the placeholder is a stable hash of the chat id
        // (`composerPlaceholder`), so the same id shows the same placeholder.
        s.draft_id = "00000000-0000-4000-8000-000000000001".to_owned();
        s.sync();
    });
    app.wait_for_toasts_to_clear();
    // TS: an empty draft shows Aiden Live in Send's place on macOS and Linux.
    app.wait_until("Aiden Live in Send's place", |a| a.button("Set up Aiden Live").is_some());
    let mut problems = Vec::new();

    // main chat window with the composer
    problems.extend(audit(&app, "chat window"));
    contains_in_order(
        &app,
        &[
            ("main", ""),
            ("region", "Conversation"),
            // `composerContextChips(...).barMode`: the workspace bar and its chip. TS's regex is
            // `<label>. Choose a workspace.`; the harness workspace is named as the fixture says.
            ("group", "Composer workspace bar"),
            ("button", "Aiden. Choose a workspace."),
            // TS finds the composer by element (`page.locator("textarea")`); the Rune textbox is
            // named by its placeholder, so match the role only.
            ("textbox", ""),
            ("button", "Attach files or images"),
            ("button", "Selected model: *"),
            ("button", "Set up Aiden Live"),
        ],
    );
    assert_golden(&app, "a11y-chat-window", &mut problems);

    // model picker popover
    app.click_key(aiden_feature_models::popover::TRIGGER_KEY);
    app.wait_until("Choose agent", |a| a.role("dialog", "Choose agent").is_some());
    app.wait_until("the Agent Slider focused", |a| is_focused(a, "slider", "Agent Slider"));
    problems.extend(audit(&app, "agent slider"));
    contains_in_order(
        &app,
        &[
            ("dialog", "Choose agent"),
            ("button", "Reset to *"),
            ("slider", "Agent Slider"),
            ("list", "Stops without a model to run"),
            ("separator", ""),
            ("button", "Other models…*"),
            ("button", "Customize slider…"),
        ],
    );
    app.click_key(aiden_feature_models::popover::OTHER_MODELS_KEY);
    app.wait_until("the Chat model combobox focused", |a| is_focused(a, "combobox", "Chat model"));
    problems.extend(audit(&app, "model picker"));
    contains_in_order(
        &app,
        &[
            ("dialog", "Choose agent"),
            ("button", "Back to slider"),
            ("heading", "Other models"),
            // The region is named by the heading (`labelled_by`), which only the AccessKit tree
            // resolves; its name is checked there below.
            ("region", ""),
            ("combobox", "Chat model"),
            ("listbox", "Suggestions"),
            ("option", ""),
        ],
    );
    assert!(
        a11y_nodes(&app).iter().any(|n| role_of(n) == "region" && name_of(n) == "Other models"),
        "region \"Other models\""
    );
    assert!(app.has_state("combobox", "Chat model", "expanded"));
    let listed = app.h.tree();
    let options: Vec<&Value> = listed.as_array().into_iter().flatten().filter(|n| role_of(n) == "option").collect();
    assert!(
        options
            .iter()
            .any(|n| n.get("states").and_then(Value::as_array).is_some_and(|s| s.iter().any(|v| v == "selected"))),
        "an option is selected: {options:?}"
    );
    // Escape returns to the slider first, then closes the popover.
    app.press("Escape");
    app.wait_until("the Agent Slider focused again", |a| is_focused(a, "slider", "Agent Slider"));
    app.press("Escape");
    app.wait_until("the popover closes", |a| a.role("dialog", "Choose agent").is_none());

    // settings: Providers and Appearance
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Providers);
    app.wait_until("Your connections", |a| a.role("heading", "Your connections").is_some());
    problems.extend(audit(&app, "settings providers"));
    contains_in_order(
        &app,
        &[
            ("navigation", "Settings"),
            ("button", "Models & Providers"),
            ("button", "Preferences"),
            ("heading", "Models & Providers"),
            ("heading", "Your connections"),
            ("button", "Connect another AI"),
        ],
    );
    assert_golden(&app, "a11y-settings-providers", &mut problems);

    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Appearance);
    app.wait_until("Themes", |a| a.role("radiogroup", "Themes").is_some());
    problems.extend(audit(&app, "settings appearance"));
    contains_in_order(
        &app,
        &[
            ("region", "Theme"),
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
    assert!(!app.has_state("radio", "Light", "checked"));
    assert!(!app.has_state("radio", "Dark", "checked"));
    assert!(app.has_state("radio", "Aiden", "checked"));
    // The React reference story seeds the variant's own mode (light), so the tree is compared
    // with the Light card chosen.
    app.click_role("radio", "Light");
    app.wait_until("Light checked", |a| a.has_state("radio", "Light", "checked"));
    assert_golden(&app, "a11y-settings-appearance", &mut problems);

    // confirm dialog
    app.click_button("Back to app");
    app.send("Audit me");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    assert!(app.has_text("Audit me"));
    app.h.update(|s, tx| {
        assert!(aiden_desktop::commands::run(s, CommandId::ChatDelete, tx), "chat.delete ran");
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
    assert_golden(&app, "a11y-delete-dialog", &mut problems);
    app.press("Escape");
    app.wait_until("the confirm dialog closes", |a| a.role("alertdialog", "Delete this chat?").is_none());
    assert!(app.has_text("Audit me"), "Escape keeps the chat");
    assert!(app.state().open_chat_id().is_some(), "Escape keeps the chat open");

    assert!(problems.is_empty(), "accessibility problems:\n{}", problems.join("\n"));
}
