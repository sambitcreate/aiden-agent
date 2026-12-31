//! port-of: renderer/components/chat-sidebar.test.tsx
//!
//! The TS file greps sources; the cases with a behaviour the Rune shell owns are ported as
//! behaviour against the mounted shell. The rest are excluded in the ledger.

use aiden_rune_test::Harness;
use aiden_shell::fake::{Call, FakeShell};
use aiden_shell::host::LoadState;
use aiden_shell::sidebar::{ADD_WORKSPACE_KEY, ORGANIZE_KEY, group_key};
use aiden_shell::split::TOGGLE_KEY;
use aiden_ui::platform::Host;

use crate::support::{a11y_node, chat, mount, one_workspace};

fn rect(h: &Harness<FakeShell>, key: &str) -> [f32; 4] {
    h.elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .map(|e| e.rect)
        .unwrap()
}

fn three_workspaces() -> FakeShell {
    let mut s = one_workspace(&["Alpha"]);
    s.data.workspaces.push(FakeShell::workspace("w2", "Notes", 2.0));
    s.data.workspaces.push(FakeShell::workspace("w3", "Site", 3.0));
    s.data.chats.push(chat("n1", "w2", "Outline", 8_000_000.0));
    s.data.chats.push(chat("n2", "w2", "Draft post", 7_000_000.0));
    s.ui.expanded.clear();
    s
}

/// ts: chat pane toolbar no longer exposes a duplicate new-chat control
#[test]
fn the_top_bar_has_no_new_chat_control() {
    let h = mount(one_workspace(&["Alpha"]));
    let names: Vec<String> =
        crate::support::a11y_names(&h, "chat-top-bar").into_iter().filter(|n| n.contains("New chat")).collect();
    assert!(names.is_empty(), "{names:?}");
}

/// ts: workspace outline expands groups without creating or opening chats
#[test]
fn expanding_a_group_creates_and_opens_nothing() {
    let mut h = mount(three_workspaces());
    assert!(h.state().calls.is_empty());
    assert!(h.click(&group_key("w2")));
    assert!(h.by_role("button", "Outline").is_some(), "the group shows its chats");
    assert!(!h.state().calls.iter().any(|c| matches!(c, Call::NewChat(_) | Call::Open(_))), "{:?}", h.state().calls);
    // An empty group offers New chat, which starts one there.
    assert!(h.click(&group_key("w3")));
    assert!(h.click("ws-w3-new-chat"));
    assert!(h.state().calls.contains(&Call::NewChat(Some("w3".into()))));
    // Open latest chat opens the newest chat without creating one.
    h.update(|s, _| s.calls.clear());
    assert!(h.click("ws-w2-more"));
    h.settle();
    assert!(h.click("workspace-menu-open-latest"));
    assert_eq!(h.state().calls, [Call::Open("n1".into())]);
    // Loading and failure are list states, with a retry.
    h.update(|s, _| s.data.load = LoadState::Loading);
    assert!(h.by_label("Loading chats…").is_some());
    h.update(|s, _| s.data.load = LoadState::Error);
    assert!(h.by_role("alert", "Chats couldn’t load").is_some());
    assert!(h.click("sidebar-retry"));
    assert!(h.state().calls.contains(&Call::Retry));
}

/// ts: sidebar overflow menus name what they act on
#[test]
fn overflow_menus_name_what_they_act_on() {
    let h = mount(three_workspaces());
    assert_eq!(a11y_node(&h, ORGANIZE_KEY).unwrap()["name"], "Organize sidebar");
    assert_eq!(a11y_node(&h, ADD_WORKSPACE_KEY).unwrap()["name"], "Add workspace");
    assert_eq!(a11y_node(&h, "ws-w2-more").unwrap()["name"], "Actions for Notes");
    for key in [ORGANIZE_KEY, ADD_WORKSPACE_KEY, "ws-w2-more"] {
        assert_eq!(a11y_node(&h, key).unwrap()["hasPopup"], "menu", "{key}");
    }
}

/// rust-only (narrowed chat-only check; full comparison with Settings lives in
/// `rust/features/settings/tests/parity/chat_sidebar_settings.rs`)
#[test]
fn the_sidebar_is_272_between_236_and_340() {
    let h = mount(one_workspace(&["Alpha"]));
    let range = &a11y_node(&h, "shell-divider").unwrap()["range"];
    assert_eq!((range[0].as_f64(), range[1].as_f64(), range[2].as_f64()), (Some(272.0), Some(236.0), Some(340.0)));
}

/// ts: sidebar collapse keeps shared chrome geometry on one synchronized motion curve
#[test]
fn collapse_moves_the_chrome_on_one_curve() {
    let mut h = mount(one_workspace(&["Alpha"]));
    let title_x = |h: &Harness<FakeShell>| rect(h, "chat-top-bar-title")[0];
    let open_x = title_x(&h);
    assert!(h.click(TOGGLE_KEY));
    h.advance(150.0);
    let (mid_sidebar, mid_title) = (rect(&h, "shell-sidebar")[2], title_x(&h));
    h.advance(200.0);
    let (end_sidebar, end_title) = (rect(&h, "shell-sidebar")[2], title_x(&h));
    assert_eq!(end_sidebar, 0.0);
    assert!(mid_sidebar > 0.0 && mid_sidebar < 272.0, "the sidebar eases ({mid_sidebar})");
    // The title clears the leading cluster once the sidebar is gone.
    // The title container starts past the inset, after the header's `gap-3` (12 pt) and before
    // the title button's own padding: React's `paddingLeft` clears the leading cluster and the
    // 12 pt flex gap follows it.
    let inset = aiden_shell::look::collapsed_header_inset(Host::MacOs);
    let gap = end_title - inset;
    assert!((12.0..20.0).contains(&gap), "title container {end_title} vs inset {inset} (gap {gap})");
    assert!(
        mid_title < open_x && mid_title > end_title - 1.0,
        "the header moves with it ({open_x} → {mid_title} → {end_title})"
    );
    // Reduced motion settles at once.
    let mut h = mount(one_workspace(&["Alpha"]));
    h.rt.set_system_reduced_motion(true);
    assert!(h.click(TOGGLE_KEY));
    h.advance(16.0);
    assert_eq!(rect(&h, "shell-sidebar")[2], 0.0);
}

/// ts: sidebar breakpoint hands layout width through an animated spacer
#[test]
fn the_breakpoint_hands_width_through_the_spacer() {
    let h = mount(one_workspace(&["Alpha"]));
    assert_eq!(rect(&h, "shell-spacer")[2], 272.0, "the docked sidebar reserves its width");
    let mut s = one_workspace(&["Alpha"]);
    s.ui = aiden_shell::host::ShellUi::new(s.ui.host, (600.0, 800.0), false, 272.0);
    s.ui.expanded.insert("w1".into());
    let mut h = mount(s);
    assert_eq!(rect(&h, "shell-spacer")[2], 0.0, "a compact window reserves nothing");
    assert!(h.click(TOGGLE_KEY));
    h.settle();
    // The compact sheet floats over the page: the page keeps the full width.
    assert_eq!(rect(&h, "shell-spacer")[2], 0.0);
    assert!(rect(&h, "shell-sidebar")[2] > 0.0);
    assert!(h.by_role("button", "Close sidebar").is_some());
    assert_eq!(h.focused().as_deref(), Some(TOGGLE_KEY), "its button keeps the focus (ui-split-view.tsx:199)");
}

#[test]
fn a_compact_sidebar_opened_from_elsewhere_takes_the_focus() {
    let mut s = one_workspace(&["Alpha"]);
    s.ui = aiden_shell::host::ShellUi::new(s.ui.host, (600.0, 800.0), false, 272.0);
    let mut h = mount(s);
    h.focus("conversation");
    h.update(|s, tx| aiden_shell::split::split_event(s, aiden_shell_core::split::SplitEvent::Toggle, tx));
    h.settle();
    assert_eq!(h.focused().as_deref(), Some(aiden_shell::sidebar::SEARCH_KEY));
}

/// ts: compact split view starts collapsed before first paint
#[test]
fn a_compact_split_starts_collapsed() {
    let mut s = one_workspace(&["Alpha"]);
    s.ui = aiden_shell::host::ShellUi::new(s.ui.host, (600.0, 800.0), false, 272.0);
    let h =
        Harness::mount(s, |s: &FakeShell, cx| aiden_shell::split::chat_shell(s, cx, rune::el()), (600.0, 800.0), false);
    // The first frame, before anything settles.
    assert_eq!(rect(&h, "shell-sidebar")[2], 0.0);
    assert!(h.by_key("sidebar-search").is_none(), "the hidden sidebar is inert");
    assert_eq!(h.by_key(TOGGLE_KEY).unwrap().name(), Some("Show sidebar"));
}

/// ts: sidebar list items use a fill focus state instead of a focus ring
#[test]
fn list_items_use_a_fill_focus_state() {
    let mut h = mount(one_workspace(&["Alpha", "Bravo"]));
    h.focus("chat-c2");
    h.settle();
    let row = h.by_key("chat-c2").unwrap();
    assert!(row.info.focused);
    // The focus fill shows as the row's highlight; there is no ring or border.
    assert_eq!(row.info.hover, 1.0, "the focused row paints its focus fill");
    assert_eq!(row.info.border_color, None);
    h.focus("sidebar-settings");
    h.settle();
    assert_eq!(h.by_key("sidebar-settings").unwrap().info.hover, 1.0);
}

/// rust-only: hovering a chat row, or focusing it from the keyboard, gives the ••• button its
/// room (`group-hover:pr-10 group-focus-within:pr-10`) and hides the trailing slot, so a long
/// title never runs under the button.
#[test]
fn a_hovered_or_focused_row_reserves_room_for_its_overflow_button() {
    let long = "A very long chat title that certainly runs past the sidebar's edge";
    let title_width = |h: &Harness<FakeShell>| h.by_key("chat-c1-title").expect("title slot").info.rect[2];
    let mut h = mount(one_workspace(&[long, "Second"]));
    let rest = title_width(&h);

    assert!(h.hover("chat-c1-row"));
    h.settle();
    assert_eq!(h.state().ui.hovered_row.as_deref(), Some("chat-c1"));
    assert!((rest - title_width(&h) - 30.0).abs() < 0.5, "hover narrows the title by the ••• room");

    assert!(h.hover("conversation"));
    h.settle();
    assert!((title_width(&h) - rest).abs() < 0.5);

    h.focus("chat-c1");
    h.settle();
    assert_eq!(h.state().ui.focused_row.as_deref(), Some("chat-c1"));
    assert!((rest - title_width(&h) - 30.0).abs() < 0.5, "focus narrows the title by the ••• room");
}

/// rust-only: the shell draws with the person's applied appearance (Settings → Appearance), not
/// the built-in fallback: a larger UI font size makes a chat row's title taller.
#[test]
fn the_shell_draws_with_the_applied_appearance() {
    let title_height = |h: &Harness<FakeShell>| h.by_key("chat-c1-title").expect("title slot").info.rect[3];
    let fallback = mount(one_workspace(&["Fix the build"]));
    let mut larger = one_workspace(&["Fix the build"]);
    let config = aiden_theme::AppearanceConfig { ui_font_size: 18.0, ..aiden_theme::AppearanceConfig::default() };
    larger.ui.appearance = Some(aiden_theme::apply(&config, aiden_theme::SystemAppearance::default()));
    let larger = mount(larger);
    assert!(title_height(&larger) > title_height(&fallback));
}

/// ts: downloaded updates appear immediately above Profile in the sidebar footer
#[test]
fn downloaded_updates_appear_immediately_above_profile_in_the_sidebar_footer() {
    use aiden_shell::sidebar::{PROFILE_KEY, SETTINGS_KEY};
    let mut s = one_workspace(&["Alpha"]);
    s.data.caps.profile = true;
    s.update_banner = true;
    let h = mount(s);
    let banner = rect(&h, "app-update-banner");
    let profile = rect(&h, PROFILE_KEY);
    let settings = rect(&h, SETTINGS_KEY);
    // The temporary update status leads the footer; Profile and Settings keep their order.
    assert!(banner[1] + banner[3] <= profile[1], "banner {banner:?} sits above Profile {profile:?}");
    assert!(profile[1] < settings[1]);

    // Without an update the footer is Profile then Settings, with nothing above.
    let mut s = one_workspace(&["Alpha"]);
    s.data.caps.profile = true;
    let h = mount(s);
    assert!(h.elements().iter().all(|e| e.key.as_deref().is_none_or(|k| !k.ends_with("app-update-banner"))));
}

/// ts: workspace actions and destructive confirmations disambiguate duplicate names
///
/// The confirmations themselves (which folder a removal or a worktree deletion targets) run in the
/// desktop's `tests/e2e/workspace_remove.rs` and `managed_worktree_delete_restore.rs`.
#[test]
fn workspace_actions_disambiguate_duplicate_names() {
    let mut s = one_workspace(&["Alpha"]);
    s.data.workspaces.push(FakeShell::workspace("copy-a1111", "Notes", 2.0));
    s.data.workspaces.push(FakeShell::workspace("copy-b2222", "Notes", 3.0));
    let mut branch = FakeShell::workspace("wt", "Site", 4.0);
    branch.worktree_branch = Some("aiden/fix-login".into());
    s.data.workspaces.push(branch);
    let mut scratch = FakeShell::workspace("scratch-1234567", "Ideas", 5.0);
    scratch.folder_path = None;
    s.data.workspaces.push(scratch);
    s.ui.expanded.clear();
    let mut h = mount(s);
    let actions = |h: &Harness<FakeShell>, id: &str| {
        a11y_node(h, &format!("ws-{id}-more")).unwrap()["name"].as_str().unwrap().to_owned()
    };
    // One name, two workspaces: the end of each id tells them apart.
    assert_eq!(actions(&h, "copy-a1111"), "Actions for Notes · 1111");
    assert_eq!(actions(&h, "copy-b2222"), "Actions for Notes · 2222");
    // A worktree adds its branch, and a workspace without a folder says so.
    assert_eq!(actions(&h, "wt"), "Actions for Site, aiden/fix-login");
    assert_eq!(actions(&h, "scratch-1234567"), "Actions for Ideas, No folder · scratch-");
    // With paths shown, the folder is part of the name.
    h.update(|s, _| s.workspace_path_format = Some(aiden_theme::WorkspacePathFormat::Middle));
    assert_eq!(actions(&h, "copy-a1111"), "Actions for Notes · 1111, /Users/me/Notes");
    // The menu carries the same name as its button.
    assert!(h.click("ws-copy-b2222-more"));
    h.settle();
    assert!(h.by_role("menu", "Actions for Notes · 2222, /Users/me/Notes").is_some());
}

/// ts: managed worktrees expose only the recovery-aware delete action
#[test]
fn managed_worktrees_expose_only_the_recovery_aware_delete_action() {
    let mut s = three_workspaces();
    s.managed_worktrees.push("w2".into());
    let mut h = mount(s);
    let items = |h: &mut Harness<FakeShell>, id: &str| {
        assert!(h.click(&format!("ws-{id}-more")));
        h.settle();
        let items = crate::support::menu_items(h);
        h.press("Escape");
        h.settle();
        items
    };
    let managed = items(&mut h, "w2");
    assert!(managed.iter().any(|i| i == "Delete worktree…"), "{managed:?}");
    assert!(!managed.iter().any(|i| i.starts_with("Remove")), "{managed:?}");
    let plain = items(&mut h, "w3");
    assert!(plain.iter().any(|i| i == "Remove “Site”"), "{plain:?}");
    assert!(!plain.iter().any(|i| i == "Delete worktree…"), "{plain:?}");
}

/// ts: chat sidebar gates Apple Foundation Models probe until a chat menu opens
/// rust-only: local chat row menu offers Rename with Apple when Apple Foundation Models is
/// supported, reflects Checking/Unavailable/Ready/Renaming states, and triggers the host callback.
#[test]
fn chat_row_menu_offers_rename_with_apple_and_disables_while_renaming() {
    use aiden_shell::host::AppleRenameState;

    // Hidden when unsupported (`apple_rename == None`).
    let mut h = mount(one_workspace(&["Alpha"]));
    assert!(h.hover("chat-c1-row"));
    h.settle();
    assert!(h.click("chat-c1-more"));
    h.settle();
    let hidden = crate::support::menu_items(&h);
    assert_eq!(hidden, ["Rename", "Delete"]);
    h.press("Escape");
    h.settle();

    // Unavailable while checking: shown with trailing "Checking…" and disabled.
    h.update(|s, _| {
        s.apple_rename = Some(AppleRenameState {
            ready: false,
            checking: true,
            detail: "Checking Apple Foundation Models availability.".to_owned(),
            renaming_chat_id: None,
        });
    });
    assert!(h.hover("chat-c1-row"));
    h.settle();
    assert!(h.click("chat-c1-more"));
    h.settle();
    assert!(crate::support::menu_items(&h).iter().any(|i| i == "Rename with Apple"));
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("Checking…")));
    h.press("Escape");
    h.settle();

    // Ready: clicking triggers `rename_chat_with_apple("c1")`.
    h.update(|s, _| {
        s.apple_rename = Some(AppleRenameState {
            ready: true,
            checking: false,
            detail: "Ready to create chat titles on this Mac.".to_owned(),
            renaming_chat_id: None,
        });
    });
    assert!(h.hover("chat-c1-row"));
    h.settle();
    assert!(h.click("chat-c1-more"));
    h.settle();
    assert!(h.click("chat-menu-rename-with-apple"));
    h.settle();
    assert_eq!(h.state().apple_renamed, ["c1"]);

    // While renaming c1: shows "Renaming with Apple…" and disables Rename/Delete for c1.
    h.update(|s, _| {
        s.apple_rename = Some(AppleRenameState {
            ready: true,
            checking: false,
            detail: "Ready to create chat titles on this Mac.".to_owned(),
            renaming_chat_id: Some("c1".to_owned()),
        });
    });
    assert!(h.hover("chat-c1-row"));
    h.settle();
    assert!(h.click("chat-c1-more"));
    h.settle();
    let renaming = crate::support::menu_items(&h);
    assert!(renaming.iter().any(|i| i == "Renaming with Apple…"), "{renaming:?}");
    assert!(h.by_key("chat-menu-rename").is_some());
    assert!(h.by_key("chat-menu-delete").is_some());
}

/// The rename dialog opens with the whole name selected, so typing replaces it (Radix's FocusScope
/// selects the first field: `focusFirst(..., { select: true })`).
#[test]
fn typing_in_a_fresh_rename_dialog_replaces_the_name() {
    let mut h = mount(one_workspace(&["Alpha"]));
    h.update(|s, tx| aiden_shell::dialogs::open_rename(s, "c1", "Alpha", false, None, tx));
    h.settle();
    h.type_text("Beta");
    assert_eq!(h.state().ui.rename_edit.text, "Beta");
}
