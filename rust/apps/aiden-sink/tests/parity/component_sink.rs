//! port-of: renderer/component-sink/component-sink.test.tsx

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use aiden_rune_test::Harness;
use aiden_sink::SinkState;
use aiden_sink::page::{COVERS, page_stories, page_view};
use aiden_theme::config::{AppearanceMode, PresetId, preset_variant};
use aiden_theme::{AppearanceConfig, Scheme};

/// Shared primitives the sink leaves out on purpose. Anything else `aiden_ui::components` exports
/// as an element must appear in the sink, so a new primitive fails here until it gets a case.
const NOT_IN_SINK: &[(&str, &str)] = &[
    ("bot_cards::ask_actions", "Deny and Allow of a Bot chat's ask card, shown in Bot chats"),
    ("bot_cards::ask_card", "a Bot chat's ask card, shown in Bot chats"),
    ("bot_cards::ask_icon_tile", "the picture of a Bot chat's ask card, shown in Bot chats"),
    ("bot_cards::ask_well", "the review box of a Bot chat's ask card, shown in Bot chats"),
    ("bot_cards::connected_badge", "the green badge, with the word Connected"),
    ("bot_cards::popup_menu", "the dropdown menu, with the Bot panel's own rows"),
    ("bot_cards::popup_menu_row", "a row of the Bot panel's dropdown menu"),
    ("bot_cards::popup_menu_separator", "a line of the Bot panel's dropdown menu"),
    ("bot_cards::receipt_line", "a Bot chat's line for something that happened, shown in Bot chats"),
    ("bot_cards::suggestion_card", "a Bot's offer to add a routine or a skill, shown in Bot chats"),
    ("controls::radio_cards_with_icons", "the choice cards, with a glyph; the Gemini access dialogs show them"),
    ("controls::segmented_whole", "the segmented control, laid out for a scrolling strip"),
    ("date_time::date_time_popover", "the month grid and the clock over a date field; Scheduled shows it"),
    (
        "date_time::time_input",
        "the time field, a segment for each part; Scheduled and a Bot's Interruptions page show it",
    ),
    ("date_time::with_calendar_button", "the input, with the button that opens the month grid"),
    ("file_actions::file_name_link", "a file's name in a line of text, shown in the activity list"),
    ("file_actions::file_row", "a row with the menu of a file, shown in the activity list"),
    ("field::Focus", "wires focus onto a text entry; it draws nothing of its own"),
    ("field::field_error", "the words under a field that is wrong, shown in Settings"),
    ("field::input_centred", "the input, with its text in the middle; naming a new Bot shows it"),
    ("field::input_described", "the input, with what describes it named"),
    ("field::input_submitting", "the input, with a Return handler"),
    ("field::input_with", "the input, with key and focus handlers of its own"),
    (
        "floating_player::floating_player",
        "the floating picture of a Simulator or a Bot's computer, with its owner's place and size",
    ),
    ("field::scrolling_field", "the scroller around a tall text entry; it draws nothing of its own"),
    ("field::select_trigger_with_mark", "the select's trigger, with a mark before its value; Design mode shows it"),
    ("field::text_entry_shell", "the box the input and the textarea already show"),
    ("marks::custom_provider_artwork", "a picture the person chose; it has no artwork of its own"),
    ("notice_card::notice_card", "a Bot chat's notice, shown in Bot chats"),
    ("overlay::color_swatch", "the colour dot before a menu row; Design mode's Styles panel shows it"),
    ("overlay::dialog_footer_explained", "the dialog's buttons, with why confirming is off; Settings shows it"),
    ("overlay::dialog_with_icon", "the dialog, with a service's mark before its title"),
    ("overlay::info_hint", "the hint's button and popover, which the sink shows apart, with their open state"),
    ("overlay::info_hint_trigger_for", "the hint's button, naming the popover that describes it"),
    ("overlay::popup_motion", "a wrapper that animates the overlays that are shown"),
    ("overlay::alert_dialog_small_description", "the alert, with its description one step smaller"),
    ("settings::field_with_error", "the settings field, with what is wrong under its control"),
    ("settings::field_row_button_tx", "the field row button, with a handler that can move focus"),
    ("settings::opened_by_itself", "records that a card opened by itself; it draws nothing of its own"),
    ("save_banner::settings_save_banner", "the callout, with Retry and Dismiss, shown in Settings"),
    ("settings::settings_disclosure_with", "the settings fold, with its optional slots filled"),
    ("shell::divider_line", "the line of a panel divider, which the split view shows"),
    ("shell::drop_to_attach", "the sign over a message box while files are dragged; it fills the box it lies on"),
    ("shell::sidebar_scroller", "the soft fade on a sidebar's list, with room for a focus ring"),
    ("shell::edge_faded", "the soft fade on a scroller; it draws nothing without one"),
    ("shell::scroll_area", "the chat scroller, which needs a sized window pane"),
    ("shell::scroll_area_rows", "part of the chat scroller"),
    ("skeleton::page_skeleton", "a whole page's loading placeholder, shown in Settings and Bots"),
    ("skeleton::pulsing", "the breathing motion of a loading placeholder; it draws nothing of its own"),
    ("text::callout_box", "the callout's box around other content, shown in Settings"),
    ("text::callout_note", "the callout, with only a note in its body"),
    ("text::badge_icon", "the badge, with its icon inside; the sink draws the icon beside it"),
    ("theme_tile::theme_tile", "a theme's preview, shown in Appearance and first-run setup"),
    ("toast_view::toaster_at", "the toaster, offset for a window with a title bar"),
    ("usage_data_sheet::usage_data_sheet", "a whole sheet with its own data, shown in Settings"),
];

/// Every element-returning primitive `aiden_ui::components` exports: free functions by name, and
/// builders by type.
fn exported_components() -> BTreeSet<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/aiden-ui/src/components");
    let mut names = BTreeSet::new();
    let files = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir).expect("the primitives").map(|entry| entry.expect("entry").path()).collect()
    };
    let stem = |path: &Path| path.file_stem().expect("stem").to_string_lossy().into_owned();
    // A module's submodules count as the module itself, which re-exports them.
    let sources = files(&dir).into_iter().flat_map(|path| {
        let inside = if path.is_dir() { files(&path) } else { vec![path.clone()] };
        inside.into_iter().map(move |file| (stem(&path), file))
    });
    for (module, path) in sources {
        let source = std::fs::read_to_string(&path).expect("source");
        let source = source.split("#[cfg(test)]").next().unwrap_or_default();
        let mut owner: Option<String> = None;
        for (at, line) in source.match_indices('\n').map(|(i, _)| (i + 1, source[i + 1..].lines().next().unwrap_or("")))
        {
            if let Some(rest) = line.strip_prefix("impl") {
                let rest =
                    if rest.starts_with('<') { rest.split_once("> ").map_or("", |(_, r)| r) } else { rest.trim() };
                owner = Some(rest.split(['<', ' ', '{']).next().unwrap_or_default().to_owned());
            }
            let Some(name) = line.trim_start().strip_prefix("pub fn ") else { continue };
            let signature = source[at..].split(['{', ';']).next().unwrap_or_default();
            if !signature.rsplit_once("->").is_some_and(|(_, answer)| matches!(answer.trim(), "El" | "rune::El")) {
                continue;
            }
            let name = name.split(['<', '(']).next().unwrap_or_default();
            let name = if line.starts_with(' ') { owner.clone().unwrap_or_default() } else { name.to_owned() };
            names.insert(format!("{module}::{name}"));
        }
    }
    names
}

/// The app's saved appearance the page starts from: light Paper.
fn saved() -> AppearanceConfig {
    AppearanceConfig {
        mode: AppearanceMode::Light,
        light: preset_variant(PresetId::Paper, Scheme::Light),
        dark: preset_variant(PresetId::Aiden, Scheme::Dark),
        ..AppearanceConfig::default()
    }
}

/// The page, in a window tall enough to hold every case at once.
fn mount() -> Harness<SinkState> {
    let mut h = Harness::mount(SinkState::page(saved(), false), page_view, (1200.0, 9000.0), false);
    h.settle();
    h
}

fn click(h: &mut Harness<SinkState>, role: &str, name: &str) {
    let node = h.by_role(role, name).unwrap_or_else(|| panic!("no {role} named {name}"));
    h.click_node(&node);
    h.settle();
}

/// The states of every `role` named `name`, in page order.
fn states(h: &Harness<SinkState>, role: &str, name: &str) -> Vec<Vec<String>> {
    let tree = h.tree();
    let nodes = tree.as_array().into_iter().flatten();
    nodes
        .filter(|n| n["role"].as_str() == Some(role) && n["name"].as_str() == Some(name))
        .map(|n| n["states"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .collect()
}

/// Whether the only `role` named `name` reports `state`.
fn has(h: &Harness<SinkState>, role: &str, name: &str, state: &str) -> bool {
    let found = states(h, role, name);
    assert_eq!(found.len(), 1, "one {role} named {name}");
    found[0].iter().any(|s| s == state)
}

/// ts: the sink shows every shared component its modules export
#[test]
fn the_sink_shows_every_shared_component_its_modules_export() {
    let h = mount();
    let shown: BTreeSet<&str> = page_stories().map(|story| story.key).collect();
    for key in &shown {
        assert!(h.by_key(&format!("sink-case-{key}")).is_some(), "{key} is on the page");
    }
    assert!(COVERS.iter().all(|(key, _)| shown.contains(key)), "a covering story is missing from the page");

    let claims: BTreeSet<&str> = COVERS.iter().flat_map(|(_, names)| names.iter().copied()).collect();
    let exported = exported_components();
    let left_out: BTreeSet<&str> = NOT_IN_SINK.iter().map(|(name, _)| *name).collect();
    let missing: Vec<&String> =
        exported.iter().filter(|name| !claims.contains(name.as_str()) && !left_out.contains(name.as_str())).collect();
    assert!(missing.is_empty(), "add a case for each, or a NOT_IN_SINK reason: {missing:?}");
    let unknown: Vec<&&str> = claims.iter().filter(|name| !exported.contains(**name)).collect();
    assert!(unknown.is_empty(), "covered names that no shared module exports: {unknown:?}");
    let stale: Vec<&&str> = left_out.iter().filter(|name| !exported.contains(**name)).collect();
    assert!(stale.is_empty(), "NOT_IN_SINK entries that are no longer exported: {stale:?}");
}

/// ts: the sink renders each state it lists
#[test]
fn the_sink_renders_each_state_it_lists() {
    let h = mount();
    // Nine variants, each at rest, disabled and loading.
    let save = states(&h, "button", "Save");
    assert_eq!(save.len(), 18);
    assert_eq!(save.iter().filter(|s| s.iter().any(|s| s == "disabled")).count(), 9);
    assert_eq!(states(&h, "button", "Saving…").len(), 9);
    // `aria-busy` and `aria-invalid` are only in the platform's tree; the JSON one leaves them out.
    let platform = h.rt.accessibility_tree();
    let busy =
        platform.nodes.iter().filter(|(_, n)| n.is_busy() && n.author_id().is_some_and(|k| k.ends_with("-busy")));
    assert_eq!(busy.count(), 9, "each loading button says it is busy");

    assert_eq!(h.state().input_filled.text, "Weekly report");
    assert_eq!(states(&h, "textbox", "Filled").len(), 1);
    assert!(has(&h, "textbox", "Disabled", "disabled"));
    assert_eq!(states(&h, "textbox", "Invalid").len(), 1);
    let refused: Vec<&str> =
        platform.nodes.iter().filter(|(_, n)| n.invalid().is_some()).filter_map(|(_, n)| n.label()).collect();
    assert!(refused.contains(&"Invalid") && !refused.contains(&"Filled"), "{refused:?}");
    assert!(has(&h, "switch", "On", "checked"));
    assert!(has(&h, "switch", "Disabled on", "disabled"));
    assert!(has(&h, "checkbox", "Toggle me", "checked"));
    assert!(has(&h, "radio", "Unavailable", "disabled"));
    let badges = h.by_key("sink-case-badge").expect("badges").info.rect;
    for color in ["gray", "green", "red", "blue", "warning"] {
        let count = h
            .elements()
            .into_iter()
            .filter(|e| e.text.as_deref() == Some(color))
            .filter(|e| e.rect[1] >= badges[1] && e.rect[1] < badges[1] + badges[3])
            .count();
        assert_eq!(count, 2, "{color} badge with and without an icon");
    }
}

/// rust-only: the banner case shows an attached pair and a detached banner, and its notice opens its details
#[test]
fn the_banner_case_stacks_its_banners_and_opens_a_notice() {
    let mut h = mount();
    assert_eq!(h.by_key("banner-folder").expect("the warning").info.role, "alert");
    assert_eq!(h.by_key("banner-queued").expect("the queued notice").info.role, "status");
    let (folder, queued) = (h.by_key("banner-folder").unwrap().info.rect, h.by_key("banner-queued").unwrap().info.rect);
    assert!((folder[1] + folder[3] - queued[1]).abs() < 1.0, "attached banners share an edge: {folder:?} {queued:?}");
    let details = "Select a replacement folder or restore the worktree to continue.";
    let said = |h: &Harness<SinkState>| h.elements().iter().any(|e| e.text.as_deref() == Some(details));
    assert!(!said(&h));
    click(&mut h, "button", "View full notice details");
    assert!(said(&h));
}

/// ts: dialog and menu triggers open the real primitives
#[test]
fn dialog_and_menu_triggers_open_the_real_primitives() {
    let mut h = mount();
    click(&mut h, "button", "Open dialog");
    assert!(h.by_role("dialog", "Rename chat").is_some());
    assert!(h.by_role("button", "Rename").is_some());
    click(&mut h, "button", "Cancel");
    assert!(h.all_by_role("dialog").is_empty());

    click(&mut h, "button", "Delete…");
    assert!(h.by_role("alertdialog", "Delete this chat?").is_some());
    assert!(h.by_role("button", "Delete").is_some());
    click(&mut h, "button", "Cancel");
    assert!(h.all_by_role("alertdialog").is_empty());

    click(&mut h, "button", "Open menu");
    assert!(h.all_by_role("menu").len() == 1);
    assert!(has(&h, "menuitem", "Share (unavailable)", "disabled"));
    assert!(has(&h, "menuitemcheckbox", "Pinned", "checked"));
    assert!(has(&h, "menuitemradio", "Recent first", "checked"));
    let submenu = h.by_role("menuitem", "Move to").expect("the submenu");
    assert_eq!(submenu.info.expanded, Some(false), "a submenu trigger says it opens a menu");
}

/// ts: the toolbar applies a preset and scheme the way the app does, and keeps the app's cached appearance
#[test]
fn the_toolbar_applies_a_preset_and_scheme_the_way_the_app_does() {
    let mut h = mount();
    let theme = |h: &Harness<SinkState>| h.state().page.applied.as_ref().expect("applied").theme();
    let scheme = |h: &Harness<SinkState>| h.state().page.applied.as_ref().expect("applied").scheme;
    // The page starts from the app's saved appearance: light Paper.
    assert_eq!((theme(&h), scheme(&h)), ("paper", Scheme::Light));
    let paper = h.state().pal.background;

    click(&mut h, "radio", "Dark");
    assert_eq!(scheme(&h), Scheme::Dark);
    assert!(h.state().pal.dark);

    click(&mut h, "button", "Theme preset: Paper");
    click(&mut h, "menuitemradio", "Moss");
    assert_eq!(theme(&h), "moss");
    assert_ne!(h.state().pal.background, paper);
    assert!(h.by_role("button", "Theme preset: Moss").is_some());
    assert_eq!(h.state().page.base, saved());
}

/// ts: the toolbar controls reduce motion, contrast, font size, and the dev-only Worst case stress toggle
#[test]
fn the_toolbar_controls_reduce_motion_contrast_font_size_and_worst_case() {
    let mut h = mount();
    // Rune reports a pressed toggle button (`aria-pressed`) as checked.
    let pressed = |h: &Harness<SinkState>, name: &str| has(h, "button", name, "checked");
    assert!(!pressed(&h, "Reduce motion"));
    click(&mut h, "button", "Reduce motion");
    assert!(h.state().page.applied.as_ref().expect("applied").reduce_motion);
    assert!(pressed(&h, "Reduce motion"));

    assert!(!pressed(&h, "Contrast"));
    click(&mut h, "button", "Contrast");
    assert!(pressed(&h, "Contrast"));

    let small = h.state().ty.ui_font_size;
    h.click("sink-font-size");
    h.settle();
    click(&mut h, "menuitemradio", "18px");
    assert!(h.state().ty.ui_font_size > small);

    click(&mut h, "radio", "Worst case");
    assert!(h.state().page.worst);
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("Narrow 360px Settings container")));
    assert_eq!(h.state().page.base, saved());
}
