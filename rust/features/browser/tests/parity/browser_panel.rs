//! port-of: renderer/components/browser-panel.test.tsx
//!
//! The Rune `BrowserPanel` (`aiden_feature_browser::browser_panel`) and `BrowserSettings` drawn
//! through a fake host: what TS renders with `renderToStaticMarkup`, Rust reads from the live
//! element tree (roles, accessible names, field text). Cases that only grep Electron/React source
//! files, or need the floating frame, annotation editor or the environment-surface reducer, are
//! not in this file (see the ledger row).

use aiden_browser::types::{BROWSER_VIEWPORT_PRESETS, BrowserState, BrowserTab};
use aiden_feature_browser::{BrowserHost, BrowserPanelCommand, BrowserUiState, browser_panel, browser_settings_dialog};
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceConfig, SystemAppearance};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col};

struct PanelHarness {
    state: Option<BrowserState>,
    ui: BrowserUiState,
    commands: Vec<BrowserPanelCommand>,
    /// `onDock` calls (the host shows the Environment's Browser tab).
    docked: usize,
    /// The Environment sidebar shows the Browser tab (floating cases).
    sidebar: bool,
    /// The live page, once it has painted.
    surface: Option<rune::NativeSurface>,
}

impl BrowserHost for PanelHarness {
    fn browser_state(&self) -> Option<&BrowserState> {
        self.state.as_ref()
    }
    fn browser_ui(&self) -> &BrowserUiState {
        &self.ui
    }
    fn browser_ui_mut(&mut self) -> &mut BrowserUiState {
        &mut self.ui
    }
    fn browser_kit(&self) -> (Pal, Type, bool) {
        let applied = aiden_theme::apply(&AppearanceConfig::default(), SystemAppearance::default());
        (Pal::new(&applied), Type::of(&applied), true)
    }
    /// Like the app: Escape from the page ends annotating, any other key goes on to the page.
    fn on_browser_command(&mut self, command: BrowserPanelCommand, tx: &mut Tx) {
        if let BrowserPanelCommand::Key { key, .. } = &command {
            if key == "Escape" {
                self.ui.annotation_picking = None;
            } else {
                tx.live_only();
            }
        }
        self.commands.push(command);
    }
    fn browser_surface(&self, _tab_id: &str) -> Option<&rune::NativeSurface> {
        self.surface.as_ref()
    }
    fn on_browser_command_sync(&mut self, command: BrowserPanelCommand) {
        self.commands.push(command);
    }
    fn on_browser_docked(&mut self, _tx: &mut Tx) {
        self.docked += 1;
    }
}

/// The TS fixture tab: a responsive 375 × 667 page at `http://localhost:3000`.
pub(super) fn tab() -> BrowserTab {
    use aiden_browser::types::{BrowserAppearance, BrowserViewport, BrowserViewportMode};
    BrowserTab {
        presentation_chat_id: None,
        selected_in_chat: None,
        id: "tab".to_owned(),
        workspace_id: "workspace".to_owned(),
        profile_id: "default".to_owned(),
        url: "http://localhost:3000".to_owned(),
        title: "App".to_owned(),
        favicon: None,
        loading: false,
        can_go_back: false,
        can_go_forward: false,
        error: None,
        crashed: false,
        audible: false,
        muted: false,
        viewport: BrowserViewport {
            mode: BrowserViewportMode::Responsive,
            width: 375,
            height: 667,
            device_name: None,
            ratio_locked: None,
        },
        appearance: BrowserAppearance::System,
        zoom: 1.0,
        recording: false,
        grabbing: None,
        agent_controlling: false,
        floating: false,
        picture_in_picture: None,
        visible: None,
        held_for_person: None,
    }
}

fn panel_view(s: &PanelHarness, _cx: &mut rune::Cx<PanelHarness>) -> El {
    col().w_full().h_full().child(browser_panel(s))
}

fn settings_view(s: &PanelHarness, _cx: &mut rune::Cx<PanelHarness>) -> El {
    let mut root = col().w_full().h_full();
    if let Some(state) = s.state.as_ref()
        && let Some(dialog) = browser_settings_dialog(s, state, (900.0, 760.0))
    {
        root = root.child(dialog);
    }
    root
}

fn with_tab() -> PanelHarness {
    let tab = tab();
    let mut state = BrowserState::empty("workspace");
    state.active_tab_id = Some(tab.id.clone());
    state.tabs = vec![tab.clone()];
    let mut ui = BrowserUiState::default();
    ui.sync_viewport_fields(Some(&tab));
    PanelHarness { state: Some(state), ui, commands: Vec::new(), docked: 0, sidebar: false, surface: None }
}

/// ts: device controls expose all reference presets, dimensions, aspect lock and rotation
#[test]
fn device_controls_expose_all_reference_presets_dimensions_aspect_lock_and_rotation() {
    let h = Harness::mount(with_tab(), panel_view, (900.0, 700.0), false);
    assert_eq!(BROWSER_VIEWPORT_PRESETS.len(), 17);
    assert!(!h.all_by_role("combobox").is_empty());
    for label in [
        "Browser device preset",
        "Viewport width",
        "Viewport height",
        "Lock viewport aspect ratio",
        "Rotate viewport",
        "Close device toolbar",
    ] {
        assert!(h.by_name(label).is_some(), "{label}");
    }
    let value = |label: &str| h.by_name(label).and_then(|n| n.info.text.clone()).unwrap_or_default();
    assert_eq!(value("Viewport width"), "375");
    assert_eq!(value("Viewport height"), "667");
}

/// ts: browser settings distinguish global agent access from the effective workspace override
#[test]
fn browser_settings_distinguish_global_agent_access_from_the_effective_workspace_override() {
    // Behavioural form of the TS source grep: the workspace select shows the override (not the
    // global default), choosing one sends `agent_access`, the line says what is in effect, and
    // the global checkbox reflects `defaults.agentAccess === "allow"`.
    let mut host = with_tab();
    host.ui.settings_open = true;
    if let Some(state) = host.state.as_mut() {
        state.agent_access_override = aiden_browser::types::BrowserAgentAccessOverride::Off;
        state.agent_access_allowed = false;
    }
    let mut h = Harness::mount(host, settings_view, (900.0, 760.0), false);
    let select = h.by_role("combobox", "Access in this workspace").expect("workspace access select");
    let shown = h.elements().into_iter().filter(|e| e.path.starts_with(&format!("{}/", select.info.path)));
    assert!(shown.filter_map(|e| e.text).any(|t| t == "Off"), "the select shows the workspace override");
    assert!(h.by_label("Aiden browser access is off in this workspace.").is_some());
    assert!(checkbox_checked(&h, "Allow Aiden to use browsers by default"), "defaults.agentAccess === \"allow\"");

    h.click_node(&select);
    let allow = h.by_role("option", "Allow").expect("Allow option");
    h.click_node(&allow);
    assert_eq!(
        h.state().commands,
        vec![BrowserPanelCommand::SetWorkspaceAgentAccess(aiden_browser::types::BrowserAgentAccessOverride::Allow)]
    );

    // The global default off: the checkbox clears while the workspace override still governs.
    let mut host = with_tab();
    host.ui.settings_open = true;
    if let Some(state) = host.state.as_mut() {
        state.defaults.agent_access = aiden_browser::types::BrowserAgentAccess::Off;
        state.agent_access_override = aiden_browser::types::BrowserAgentAccessOverride::Allow;
        state.agent_access_allowed = true;
    }
    let h = Harness::mount(host, settings_view, (900.0, 760.0), false);
    assert!(!checkbox_checked(&h, "Allow Aiden to use browsers by default"));
    assert!(h.by_label("Aiden browser access is allowed in this workspace.").is_some());
}

/// Whether the checkbox named `name` is exposed as checked.
fn checkbox_checked(h: &Harness<PanelHarness>, name: &str) -> bool {
    h.tree().as_array().into_iter().flatten().any(|n| {
        n.get("role").and_then(|v| v.as_str()) == Some("checkbox")
            && n.get("name").and_then(|v| v.as_str()) == Some(name)
            && n.get("states")
                .and_then(|v| v.as_array())
                .is_some_and(|s| s.iter().any(|v| v.as_str() == Some("checked")))
    })
}

/// ts: a failed first browser state read replaces the endless spinner with Try again
#[test]
fn a_failed_first_browser_state_read_replaces_the_endless_spinner_with_try_again() {
    let loading = Harness::mount(
        PanelHarness {
            state: None,
            ui: BrowserUiState::default(),
            commands: Vec::new(),
            docked: 0,
            sidebar: false,
            surface: None,
        },
        panel_view,
        (900.0, 700.0),
        false,
    );
    // `role="status"` carrying "Opening browser…".
    assert!(loading.all_by_role("status").iter().any(|n| n.info.text.as_deref() == Some("Opening browser…")));

    let failed_ui =
        BrowserUiState { error: Some("Browser state is unavailable.".to_owned()), ..BrowserUiState::default() };
    let mut failed = Harness::mount(
        PanelHarness { state: None, ui: failed_ui, commands: Vec::new(), docked: 0, sidebar: false, surface: None },
        panel_view,
        (900.0, 700.0),
        false,
    );
    assert!(failed.by_label("Opening browser…").is_none());
    assert!(failed.by_label("Couldn’t open the browser").is_some());
    let retry = failed.by_role("button", "Try again").expect("Try again");
    failed.click_node(&retry);
    assert_eq!(failed.state().commands, vec![BrowserPanelCommand::RetryLoad]);
}

/// The chat area the floating frame may cover (`useFloatingContainerBounds`): below a 52 pt
/// toolbar, above the composer, 600 pt wide.
const FLOATING_CONTAINER: aiden_browser::ui_state::BrowserFloatingFrame =
    aiden_browser::ui_state::BrowserFloatingFrame { x: 0.0, y: 52.0, width: 600.0, height: 900.0 };

/// The chat with the floating browser portaled over it; the Environment sidebar holding the
/// Browser tab is mounted only when `sidebar` is on.
fn floating_view(s: &PanelHarness, _cx: &mut rune::Cx<PanelHarness>) -> El {
    let mut root = rune::row().w_full().h_full().child(col().w(600.0).h_full());
    if s.sidebar {
        root = root.child(col().w(300.0).h_full().child(browser_panel(s)));
    }
    if let Some(frame) = aiden_feature_browser::floating::browser_floating_frame_view(
        s,
        "workspace",
        FLOATING_CONTAINER,
        aiden_feature_browser::panel::browser_panel_content(s),
    ) {
        root = root.child(frame);
    }
    root
}

fn floating_host(sidebar: bool) -> PanelHarness {
    let mut host = with_tab();
    if let Some(state) = host.state.as_mut() {
        state.tabs[0].floating = true;
    }
    host.ui.sync_floating_source(host.state.as_ref().map(|s| &s.tabs[0]));
    host.sidebar = sidebar;
    host
}

/// ts: floating preview uses the live browser portal independently of sidebar visibility
#[test]
fn floating_preview_uses_the_live_browser_portal_independently_of_sidebar_visibility() {
    // Behavioural form of the TS source greps: the floating frame (`createPortal(<BrowserFloatingFrame>)`)
    // carries the live page content whether or not the Environment shows the Browser tab, the
    // Environment says the browser floats, the frame has its move/dock/PiP/close controls, a
    // header drag keeps following the pointer (pointer capture), and the frame stays inside the
    // chat area measured below the toolbar and above the composer.
    for sidebar in [false, true] {
        let h = Harness::mount(floating_host(sidebar), floating_view, (900.0, 1000.0), false);
        let frame = h.by_role("region", "Floating browser preview").expect("the floating frame");
        assert!(h.by_name("Search or enter URL").is_some(), "the page chrome lives in the frame (sidebar {sidebar})");
        let address = h.by_name("Search or enter URL").unwrap();
        let [fx, fy, fw, fh] = frame.info.rect;
        let (ax, ay) = address.center();
        assert!(ax > fx && ax < fx + fw && ay > fy && ay < fy + fh, "the address bar is inside the frame");
        assert_eq!(h.by_label("Browser is floating over chat").is_some(), sidebar);
        assert!(h.by_label("Browser is in a floating window").is_none());
        for label in ["Move floating browser", "Return browser to Environment", "Close floating browser preview"] {
            assert!(h.by_name(label).is_some(), "{label}");
        }
        assert!(h.by_role("button", "Open separate preview window").is_some(), "onPictureInPicture");
        // Inside the measured chat area, with the 12 pt gap.
        assert!(fx >= (FLOATING_CONTAINER.x + 12.0) as f32 && fy >= (FLOATING_CONTAINER.y + 12.0) as f32);
        assert!(fx + fw <= (FLOATING_CONTAINER.x + FLOATING_CONTAINER.width - 12.0) as f32 + 0.5);
        assert!(fy + fh <= (FLOATING_CONTAINER.y + FLOATING_CONTAINER.height - 12.0) as f32 + 0.5);
    }

    // Dragging the header moves the frame with the pointer, even once the pointer leaves the
    // header (setPointerCapture).
    let mut h = Harness::mount(floating_host(true), floating_view, (900.0, 1000.0), false);
    let before = h.by_role("region", "Floating browser preview").unwrap().info.rect;
    let header = h.by_name("Move floating browser").unwrap();
    let (hx, hy) = (header.info.rect[0] + 20.0, header.info.rect[1] + 16.0);
    h.rt.pointer_move(hx, hy);
    h.rt.frame(0.0);
    h.rt.pointer_down(hx, hy);
    for step in 1..=4 {
        let t = step as f32 / 4.0;
        h.rt.pointer_move(hx - 120.0 * t, hy + 90.0 * t);
        h.rt.frame(0.0);
    }
    h.rt.pointer_up(hx - 120.0, hy + 90.0);
    h.rt.frame(0.0);
    h.settle();
    let after = h.by_role("region", "Floating browser preview").unwrap().info.rect;
    assert!((after[0] - (before[0] - 120.0)).abs() < 1.0, "{before:?} -> {after:?}");
    assert!((after[1] - (before[1] + 90.0)).abs() < 1.0, "{before:?} -> {after:?}");
    assert_eq!(after[2], before[2], "a move keeps the width");
    assert!(h.state().ui.floating_gesture.is_none(), "the gesture ends on release");

    // A corner handle resizes, keeping the page's aspect ratio (375 × 667) under the chrome.
    let corner = h.by_name("Resize floating browser southwest").expect("southwest handle");
    let (cx, cy) = corner.center();
    h.rt.pointer_move(cx, cy);
    h.rt.frame(0.0);
    h.rt.pointer_down(cx, cy);
    for step in 1..=4 {
        h.rt.pointer_move(cx - 15.0 * step as f32, cy + 30.0 * step as f32);
        h.rt.frame(0.0);
    }
    h.rt.pointer_up(cx - 60.0, cy + 120.0);
    h.rt.frame(0.0);
    h.settle();
    let resized = h.by_role("region", "Floating browser preview").unwrap().info.rect;
    assert!(resized[2] > after[2], "the frame grew: {after:?} -> {resized:?}");
    let chrome = 114.0 + 54.0;
    let page_ratio = resized[2] / (resized[3] - chrome);
    assert!((page_ratio - 375.0 / 667.0).abs() < 0.02, "aspect {page_ratio}");
    assert!((resized[0] + resized[2] - (after[0] + after[2])).abs() < 1.0, "the east edge stays anchored");

    // Return docks (`onDock`), close only stops floating; PiP asks for the separate window.
    let pip = h.by_role("button", "Open separate preview window").unwrap();
    h.click_node(&pip);
    let ret = h.by_role("button", "Return browser to Environment").unwrap();
    h.click_node(&ret);
    let close = h.by_role("button", "Close floating browser preview").unwrap();
    h.click_node(&close);
    let back = h.by_role("button", "Return to Environment").expect("the Environment placeholder's button");
    h.click_node(&back);
    // The live page follows the frame: its surface is resized as the frame grows.
    let resizes: Vec<f32> = h
        .state()
        .commands
        .iter()
        .filter_map(|c| match c {
            BrowserPanelCommand::Resize { width, .. } => Some(*width),
            _ => None,
        })
        .collect();
    assert!(resizes.first() < resizes.last(), "the page resized with the frame: {resizes:?}");
    let commands: Vec<_> =
        h.state().commands.iter().filter(|c| !matches!(c, BrowserPanelCommand::Resize { .. })).cloned().collect();
    assert_eq!(
        commands,
        vec![
            BrowserPanelCommand::PictureInPicture { tab_id: "tab".to_owned(), enabled: true },
            BrowserPanelCommand::Float { tab_id: "tab".to_owned(), floating: false },
            BrowserPanelCommand::Float { tab_id: "tab".to_owned(), floating: false },
            BrowserPanelCommand::Float { tab_id: "tab".to_owned(), floating: false },
        ]
    );
    assert_eq!(h.state().docked, 2, "Return to Environment docks; Close does not");
}

/// ts: annotation keeps selected text and offers keyboard-accessible element selection
#[test]
fn annotation_keeps_selected_text_and_offers_keyboard_accessible_element_selection() {
    use aiden_browser::types::{BrowserAnnotation, BrowserBounds, BrowserElement, BrowserSnapshot};
    let element = BrowserElement {
        ref_id: "e1".to_owned(),
        tag: "button".to_owned(),
        role: None,
        text: "Save".to_owned(),
        selector: "#save".to_owned(),
        bounds: BrowserBounds { x: 10.0, y: 20.0, width: 80.0, height: 30.0 },
        attributes: None,
        source: None,
    };
    let snapshot = BrowserSnapshot {
        tab: tab(),
        text: "page".to_owned(),
        elements: vec![element.clone()],
        image: None,
        image_note: None,
        diagnostics: Vec::new(),
        accessibility_tree: None,
        console_entries: None,
        network_entries: None,
        action_timeline: None,
    };
    let initial = BrowserAnnotation {
        url: tab().url,
        comment: String::new(),
        image: None,
        image_bounds: None,
        elements: snapshot.elements.clone(),
        regions: Vec::new(),
        strokes: Vec::new(),
    };
    let mut harness = with_tab();
    harness.ui.annotation = Some(aiden_feature_browser::annotation::AnnotationEditor::new(
        "tab".to_owned(),
        snapshot,
        initial,
        Some("Selected page text".to_owned()),
        None,
    ));
    let mut h = Harness::mount(harness, panel_view, (900.0, 2600.0), false);
    let shown = |h: &Harness<PanelHarness>, needle: &str| {
        h.elements().iter().any(|e| !e.inert && e.text.as_deref().is_some_and(|t| t.contains(needle)))
    };
    assert!(shown(&h, "Selected page text"));
    // `<details><summary>Select an element by name</summary>`: the select is reached by keyboard
    // through its disclosure (Rune draws a closed disclosure's content only once it opens).
    let by_name = h.by_name("Select an element by name").expect("by-name disclosure");
    h.click_node(&by_name);
    assert!(h.by_name("Element to annotate").is_some(), "Element to annotate");
    assert!(h.by_name("Suggested style changes").is_some(), "Suggested style changes");
    assert!(h.by_name("Add to chat").is_some(), "Add to chat");
    assert!(h.by_name("Cancel annotation").is_some(), "Cancel annotation");
    assert!(h.by_name("Erase").is_some(), "Erase");
    let styles = h.by_name("Suggested style changes").expect("styles disclosure");
    h.click_node(&styles);
    for label in [
        "Font",
        "Font size",
        "Font weight",
        "Line height",
        "Text color value",
        "Background value",
        "Opacity",
        "Radius",
        "Border color value",
        "Border width",
        "Element width",
        "Element height",
        "Unlock element aspect ratio",
        "Padding",
        "Margin",
        "Gap",
    ] {
        assert!(h.by_name(label).is_some(), "{label}");
    }
    // Its rows start at the left, as `<summary>` does.
    let left = |h: &Harness<PanelHarness>, name: &str| h.by_name(name).expect("shown").info.rect[0];
    assert!((left(&h, "Select an element by name") - left(&h, "Suggested style changes")).abs() < 1.0);
    // The section measures itself, so the opened rows have their place one frame later.
    h.rt.frame(500.0);
    // A style of a few values is chosen, not typed.
    let weight = h.by_role("combobox", "Font weight").expect("Font weight");
    h.click_node(&weight);
    let bold = h.by_role("option", "700").expect("700 in the list");
    h.click_node(&bold);
    let editor = h.state().ui.annotation.as_ref().expect("the editor is open");
    assert_eq!(editor.style_edits["font-weight"].text, "700");
    assert!(h.by_role("option", "700").is_none(), "the list closes");
}

/// A key pressed in the page that the host takes for itself redraws the panel with that press. Rune's
/// own check for a missed redraw is off, as it is in a shipped build: it would hide one.
#[test]
fn a_page_key_the_host_takes_redraws_the_panel() {
    let mut host = with_tab();
    host.surface = Some(rune::NativeSurface::new());
    host.ui.annotation_picking = Some("tab".to_owned());
    let mut h = Harness::mount(host, panel_view, (900.0, 700.0), false);
    h.rt.check_live_only(false);
    h.settle();
    assert!(h.by_role("button", "Cancel annotation").is_some());

    h.focus(aiden_feature_browser::BROWSER_VIEWPORT_SLOT_KEY);
    h.press("Escape");
    assert_eq!(h.state().ui.annotation_picking, None, "the host took the key");
    assert!(h.by_role("button", "Annotate").is_some(), "the toolbar shows it");
}

/// Rust-only: the Browser menu's page look and zoom (browser-panel.tsx:1348-1377): the current look is
/// checked, and a zoom step that does not exist can't be picked.
#[test]
fn the_browser_menu_checks_the_pages_look_and_stops_zoom_at_its_limits() {
    use aiden_browser::types::BrowserAppearance;
    let menu = |zoom: f64, appearance: BrowserAppearance| {
        let mut host = with_tab();
        let state = host.state.as_mut().expect("state");
        (state.tabs[0].zoom, state.tabs[0].appearance) = (zoom, appearance);
        host.ui.more_menu_open = true;
        Harness::mount(host, panel_view, (900.0, 900.0), false)
    };
    let has = |h: &Harness<PanelHarness>, name: &str, state: &str| {
        let tree = h.tree();
        let node = tree
            .as_array()
            .into_iter()
            .flatten()
            .find(|n| n["name"] == name && n["role"].as_str().is_some_and(|role| role.starts_with("menuitem")));
        let states = node.unwrap_or_else(|| panic!("{name}: {tree}"))["states"].as_array().cloned().unwrap_or_default();
        states.iter().any(|v| v == state)
    };
    let disabled = |h: &Harness<PanelHarness>| ["Zoom out", "Zoom in"].map(|name| has(h, name, "disabled"));

    let mut h = menu(1.0, BrowserAppearance::Dark);
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("Appearance")));
    assert_eq!(["System", "Light", "Dark"].map(|name| has(&h, name, "checked")), [false, false, true]);
    assert_eq!(disabled(&h), [false, false]);
    let system = h.by_name("System").expect("System");
    h.click_node(&system);
    assert!(matches!(
        h.state().commands.last(),
        Some(BrowserPanelCommand::Appearance { appearance: BrowserAppearance::System, .. })
    ));
    assert_eq!(disabled(&menu(0.25, BrowserAppearance::System)), [true, false]);
    assert_eq!(disabled(&menu(5.0, BrowserAppearance::System)), [false, true]);
}
