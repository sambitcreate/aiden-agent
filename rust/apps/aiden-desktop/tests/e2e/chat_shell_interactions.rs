//! port-of: tests/e2e/chat-shell-interactions.spec.ts
//!
//! Shell and composer interactions driven through [`AppHarness`].

use std::path::Path;

use aiden_chats::{AppendMeta, NewChat};
use aiden_core::Platform;
use aiden_desktop::core::external_editors::{EditorLaunch, ResolvedExternalEditor};
use aiden_desktop::menu;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ToolScenario};
use aiden_feature_settings::SettingsHost;
use aiden_json::{Value, json};
use aiden_keymap::CommandId;
use aiden_keymap::overrides::KeybindingMutation;
use aiden_shell::sidebar::{GROUP_MENU, ORGANIZE_MENU, ROW_MENU, SHORTCUT_REVEAL_DELAY_MS};
use aiden_shell::top_bar_presence::{CHOOSE_EDITOR_KEY, OPEN_IN_EDITOR_BUTTON_KEY, OPEN_IN_EDITOR_GROUP_KEY};
use aiden_shell_core::focus::FocusRegion;
use aiden_shell_core::title_reveal::{CHAT_TITLE_FADE_OUT_MS, CHAT_TITLE_REVEAL_DURATION_MS};
use aiden_theme::color::contrast_ratio;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app
}

fn active_workspace_id(app: &AppHarness) -> String {
    app.state().composer_snap.active_workspace_id.clone().expect("active workspace id")
}

fn seed_chats(app: &mut AppHarness, workspace_id: &str, entries: &[(&str, &str, &str)]) -> Vec<String> {
    std::fs::create_dir_all(app.paths().user_data.join("chats")).expect("create chats dir");
    let mut ids = Vec::with_capacity(entries.len());
    for (index, (id, title, content)) in entries.iter().enumerate() {
        let mut chat = app
            .state()
            .services
            .chats
            .create(NewChat {
                id: Some((*id).to_owned()),
                title: Some((*title).to_owned()),
                workspace_id: Some(workspace_id.to_owned()),
                ..Default::default()
            })
            .expect("create seeded chat");
        let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
        app.state()
            .services
            .chats
            .append_message(&chat_id, &json!({ "role": "user", "content": *content }), AppendMeta::default())
            .expect("append user message");
        // Space out created/updated times deterministically when multiple rows share one workspace.
        let _ = index;
        let _ = &mut chat;
        app.clock.advance(1_000);
        ids.push(chat_id);
    }
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.pump();
    ids
}

fn hex_of(c: rune::Color) -> String {
    // Rune stores linear RGB floats; encode back to sRGB for WCAG `contrast_ratio`.
    let encode = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        let srgb = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        (srgb.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    format!("#{:02x}{:02x}{:02x}", encode(c.r), encode(c.g), encode(c.b))
}

fn same_color(a: rune::Color, b: rune::Color) -> bool {
    (a.r - b.r).abs() < 0.01 && (a.g - b.g).abs() < 0.01 && (a.b - b.b).abs() < 0.01 && (a.a - b.a).abs() < 0.01
}

fn menu_row(app: &AppHarness, key: &str) -> rune::ElementInfo {
    app.h
        .elements()
        .into_iter()
        .find(|e| !e.inert && e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .unwrap_or_else(|| panic!("missing menu row `{key}`"))
}

fn menu_row_text_color(app: &AppHarness, row_key: &str) -> rune::Color {
    let prefix = menu_row(app, row_key).path;
    app.h
        .elements()
        .into_iter()
        .find(|e| e.path.starts_with(&prefix) && e.role == "text" && e.text_color.is_some())
        .and_then(|e| e.text_color)
        .unwrap_or_else(|| panic!("missing text child under `{row_key}`"))
}

fn menu_row_icon_colors(app: &AppHarness, row_key: &str) -> Vec<rune::Color> {
    let prefix = menu_row(app, row_key).path;
    app.h
        .elements()
        .into_iter()
        .filter(|e| e.path.starts_with(&prefix) && e.role == "icon")
        .filter_map(|e| e.text_color)
        .collect()
}

fn primary_mods() -> rune::Mods {
    if Platform::current() == Platform::MacOs {
        rune::Mods { cmd: true, ..rune::Mods::default() }
    } else {
        rune::Mods { ctrl: true, ..rune::Mods::default() }
    }
}

fn press_fn(app: &mut AppHarness, n: u8, shift: bool) {
    app.h.rt.key(rune::KeyEvent { key: rune::Key::Function(n), mods: rune::Mods { shift, ..rune::Mods::default() } });
    app.pump();
}

fn send_primary_modifier_hold(app: &mut AppHarness, pressed: bool) {
    let key = if Platform::current() == Platform::MacOs {
        rune::PhysicalKeyCode::SuperLeft
    } else {
        rune::PhysicalKeyCode::ControlLeft
    };
    let mods = if pressed { primary_mods() } else { rune::Mods::default() };
    app.h.rt.physical_input(rune::PhysicalInput::Key {
        key,
        mods,
        pressed,
        repeat: false,
        text: None,
        consumed_mods: rune::Mods::default(),
    });
    // A window host also reports every change of the held modifiers (`App::on_modifiers`); a headless
    // runtime has no setter for that hook, so the release would go unheard.
    app.h.update(move |s, tx| aiden_desktop::on_modifiers(s, mods, tx));
    app.pump();
}

fn shortcut_hints(app: &AppHarness) -> Vec<String> {
    let prefix = if Platform::current() == Platform::MacOs { "⌘" } else { "Ctrl+" };
    let mut out: Vec<(f32, String)> = app
        .h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting)
        .filter_map(|e| {
            let t = e.text.clone()?;
            let digit = t.strip_prefix(prefix)?;
            (digit.len() == 1 && digit.chars().all(|c| c.is_ascii_digit())).then_some((e.rect[1], t))
        })
        .collect();
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.into_iter().map(|(_, t)| t).collect()
}

fn set_workspace_approval_mode(app: &mut AppHarness, workspace_id: &str, mode: &str) {
    app.h.update(|s, _| {
        s.services
            .stores
            .local
            .mutate(|cfg| {
                if let Some(arr) =
                    cfg.as_object_mut().and_then(|o| o.get_mut("workspaces")).and_then(Value::as_array_mut)
                {
                    for w in arr {
                        if w.get("id").and_then(Value::as_str) == Some(workspace_id)
                            && let Some(obj) = w.as_object_mut()
                        {
                            obj.insert("permission", Value::from("ask"));
                            obj.insert("approvalMode", Value::from(mode));
                        }
                    }
                }
                Ok(())
            })
            .expect("update workspace approval mode");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
}

fn set_workspace_permission(app: &mut AppHarness, workspace_id: &str, permission: &str) {
    app.h.update(|s, _| {
        s.services
            .stores
            .local
            .mutate(|cfg| {
                if let Some(arr) =
                    cfg.as_object_mut().and_then(|o| o.get_mut("workspaces")).and_then(Value::as_array_mut)
                {
                    for w in arr {
                        if w.get("id").and_then(Value::as_str) == Some(workspace_id)
                            && let Some(obj) = w.as_object_mut()
                        {
                            obj.insert("permission", Value::from(permission));
                        }
                    }
                }
                Ok(())
            })
            .expect("update workspace permission");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
}

/// ts: chat shell keeps local interactions isolated and keyboard-accessible
#[test]
fn chat_shell_keeps_local_interactions_isolated_and_keyboard_accessible() {
    let mut app = launched();
    app.h.update(|s, _| {
        aiden_desktop::workspaces::create(s, "Folderless v0.1", None).expect("create folderless workspace");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();
    app.click_key(aiden_feature_composer::PICKER_TRIGGER_KEY);
    app.click_starting("option", "Folderless v0.1");
    app.wait_until("Folderless headline", |a| {
        a.has_text("What should we build in ") && a.role("button", "Folderless v0.1").is_some()
    });
    app.h.focus(COMPOSER_INPUT_KEY);
    app.pump();

    // Model picker -> Enter opens Agent Slider -> Other models -> Filter -> Escape back -> Escape close.
    let picker = app
        .all("button")
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n.starts_with("Selected model:")))
        .expect("model picker");
    let picker_key = picker.key().to_owned();
    app.h.focus(&picker_key);
    app.press(" ");
    app.wait_until("Agent Slider focused", |a| a.role("slider", "Agent Slider").is_some_and(|n| n.info.focused));
    app.click_starting("button", "Other models");
    app.wait_until("Chat model combobox focused", |a| a.role("combobox", "Chat model").is_some_and(|n| n.info.focused));
    app.press("Escape");
    app.wait_until("Escape steps back to Agent Slider", |a| {
        a.role("slider", "Agent Slider").is_some_and(|n| n.info.focused) && a.role("combobox", "Chat model").is_none()
    });
    app.press("Escape");
    app.wait_until("Escape closes model popover to trigger", |a| {
        a.role("slider", "Agent Slider").is_none() && a.h.focused_node().is_some_and(|n| n.key() == picker_key)
    });

    // Slash commands open inside composer and Escape hides without clearing typed text.
    app.fill(COMPOSER_INPUT_KEY, "/");
    app.wait_until("Slash commands listbox", |a| a.role("listbox", "Slash commands").is_some());
    assert!(app.starting_with("option", "Choose model").is_some());
    app.press("Escape");
    app.wait_until("Slash commands hidden", |a| a.role("listbox", "Slash commands").is_none());
    assert_eq!(app.state().composer.edit.text, "/");
    app.fill(COMPOSER_INPUT_KEY, "");

    // Without customized workspace permissions, no approvals chip shows in composer footer.
    assert!(app.starting_with("button", "Approvals:").is_none());

    // Paste an image attachment, verify large remove target and clear via "New Agent".
    app.fill(COMPOSER_INPUT_KEY, "Draft and attachment stay with this chat only.");
    const PNG_1X1: [u8; 70] = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31, 21,
        196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29,
        0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let staged = app.paths().user_data.join("paste.png");
    std::fs::write(&staged, PNG_1X1).unwrap();
    app.h.rt.paste_content(rune::ClipboardContent::new("").with_files(vec![staged.clone()]));
    app.pump();
    let remove = app.button("Remove paste.png").expect("attachment remove button");
    let [_x, _y, w, h] = remove.info.rect;
    assert!(w >= 40.0 && h >= 40.0, "hit target at least 40x40, got {w}x{h}");
    app.click_button("Remove paste.png");
    assert!(app.button("Remove paste.png").is_none());
    app.h.rt.paste_content(rune::ClipboardContent::new("").with_files(vec![staged]));
    app.pump();
    assert!(app.button("Remove paste.png").is_some());

    app.click_button("New Agent");
    assert!(app.role("heading", "New agent").is_some());
    assert!(app.state().composer.edit.text.is_empty());
    assert!(app.button("Remove paste.png").is_none());

    // Sidebar search filters down to "No matches" and clears cleanly.
    app.fill(aiden_shell::sidebar::SEARCH_KEY, "not-a-real-chat-title");
    assert!(app.has_text("No matches"));
    app.fill(aiden_shell::sidebar::SEARCH_KEY, "");
    assert!(!app.has_text("No matches"));

    // Command+B toggles sidebar collapsed state.
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("mod+b");
    app.wait_until("Show sidebar button", |a| a.button("Show sidebar").is_some());
    assert!(app.state().shell.split.state().collapsed);
    app.press("mod+b");
    app.wait_until("Hide sidebar button", |a| a.button("Hide sidebar").is_some());
    assert!(!app.state().shell.split.state().collapsed);
}

/// ts: joined editor actions keep square hover seams and visible keyboard focus
#[test]
fn joined_editor_actions_keep_square_hover_seams_and_visible_keyboard_focus() {
    let mut app = launched();
    app.set_external_editors(vec![
        ResolvedExternalEditor::file_manager(Platform::current()),
        ResolvedExternalEditor {
            id: "vscode".to_owned(),
            label: "VS Code".to_owned(),
            app_path: std::path::PathBuf::from("/Applications/Visual Studio Code.app"),
            launch: EditorLaunch::Bundle { bundle_id: "com.microsoft.VSCode".to_owned() },
        },
    ]);
    let expected_name =
        if Platform::current() == Platform::MacOs { "Open workspace in Finder" } else { "Open workspace in Files" };
    app.h.settle();
    app.pump();
    let group = app.role("group", "Open workspace in editor").expect("open-in-editor group");
    let open = app.button(expected_name).expect("open button");
    let choose = app.button("Choose editor").expect("choose button");
    assert!(!app.is_disabled("button", expected_name));
    assert!((group.info.rect[3] - 28.0).abs() <= 0.5, "group rect: {:?}", group.info.rect);
    // Joined halves touch tightly around the 1px separator without spilling outside the group.
    assert!(open.info.rect[0] >= group.info.rect[0] - 0.5);
    assert!(choose.info.rect[0] + choose.info.rect[2] <= group.info.rect[0] + group.info.rect[2] + 0.5);
    let _ = (OPEN_IN_EDITOR_GROUP_KEY, OPEN_IN_EDITOR_BUTTON_KEY);

    // Clicking Open opens the preferred editor and records the folder.
    app.click_button(expected_name);
    assert_eq!(app.opened_editors().len(), 1);
    assert_eq!(app.opened_editors()[0].1, app.workspace_dir().to_path_buf());

    // Command+O (`workspace.openPreferredEditor`) dispatches through the v0.1 command surface.
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("mod+o");
    assert_eq!(app.opened_editors().len(), 2, "Command+O opens the preferred editor");

    // Keyboard Tab between halves keeps visible keyboard focus, and Enter opens Choose editor menu.
    app.h.focus(OPEN_IN_EDITOR_BUTTON_KEY);
    app.press("Tab");
    app.wait_until("Choose editor focused with keyboard ring after Tab", |a| {
        a.h.focused_node().is_some_and(|n| n.key().ends_with(CHOOSE_EDITOR_KEY) && n.info.focus_visible)
    });
    app.press("Enter");
    app.wait_until("Choose editor menu opens on keyboard Enter with first menuitem focused", |a| {
        a.role("menu", "Choose editor").is_some() && a.all("menuitem").first().is_some_and(|item| item.info.focused)
    });
    app.press("Escape");
    app.wait_until("Escape returns focus to Choose editor", |a| {
        a.role("menu", "Choose editor").is_none()
            && a.h.focused_node().is_some_and(|n| n.key().ends_with(CHOOSE_EDITOR_KEY))
    });

    // Picking VS Code from the editor menu opens it and remembers it as the new preferred editor.
    app.click_button("Choose editor");
    app.wait_until("Choose editor menu opens on click", |a| a.role("menu", "Choose editor").is_some());
    app.click_role("menuitem", "VS Code");
    assert_eq!(app.opened_editors().last().map(|(id, _)| id.as_str()), Some("vscode"));
    app.wait_until("Open button updates label to VS Code", |a| a.button("Open workspace in VS Code").is_some());
}

/// ts: sidebar overflow menus stay to the right of the sidebar
#[test]
fn sidebar_overflow_menus_stay_to_the_right_of_the_sidebar() {
    let mut app = launched();
    let sidebar = app.h.by_key(aiden_shell::sidebar::SIDEBAR_KEY).expect("sidebar");
    app.click_button("Organize sidebar");
    let menu_node = app.role("menu", "Organize sidebar").expect("organize menu");
    assert!(menu_node.info.rect[0] >= sidebar.info.rect[0] + sidebar.info.rect[2] - 0.5);
    app.press("Escape");

    // Seed 12 extra workspaces so bottom groups sit in the lower half.
    app.h.update(|s, _| {
        for i in 1..=12 {
            aiden_desktop::workspaces::create(s, &format!("Overflow fixture {i}"), None).expect("create overflow ws");
        }
        s.reload_workspaces();
        s.sync();
    });
    app.pump();

    // Widen sidebar to maximum (340pt) via separator End key.
    app.h.focus("shell-divider");
    app.press("End");
    app.advance_clock(350);
    let sidebar_rect = app.h.by_key(aiden_shell::sidebar::SIDEBAR_KEY).unwrap().info.rect;
    assert!((sidebar_rect[2] - 340.0).abs() <= 1.0);

    // Open an overflow menu on a group near the bottom and verify it clears sidebar and stays inside viewport.
    // A workspace without a folder says so in its name (`workspaceAccessibleName`).
    let name = app
        .all("button")
        .iter()
        .filter_map(aiden_rune_test::Node::name)
        .find(|name| name.starts_with("Actions for Overflow fixture 12, No folder"))
        .expect("overflow group actions")
        .to_owned();
    let target = app.button(&name).expect("overflow group actions");
    let (tx, ty) = target.center();
    app.h.rt.pointer_move(tx, ty);
    app.pump();
    app.click_button(&name);
    let gmenu = app.h.by_key(GROUP_MENU).expect("group menu");
    assert!(gmenu.info.rect[0] >= sidebar_rect[0] + sidebar_rect[2] - 0.5);
    assert!(gmenu.info.rect[1] >= 0.0 && gmenu.info.rect[1] + gmenu.info.rect[3] <= 800.0);

    app.resize((1280.0, 620.0));
    let gmenu_shrunk = app.h.by_key(GROUP_MENU).expect("group menu after shrink");
    assert!(gmenu_shrunk.info.rect[1] >= 0.0 && gmenu_shrunk.info.rect[1] + gmenu_shrunk.info.rect[3] <= 620.0);
    app.press("Escape");
    assert!(app.h.by_key(GROUP_MENU).is_none());
}

/// ts: highlighted menu rows keep readable content and destructive rows stay red
#[test]
fn highlighted_menu_rows_keep_readable_content_and_destructive_rows_stay_red() {
    for dark in [false, true] {
        let mut app = AppHarness::launch(Options { dark, ..Options::default().with_workspace("Aiden E2E workspace") });
        app.finish_lm_studio_onboarding();
        let ws = active_workspace_id(&app);
        seed_chats(&mut app, &ws, &[("menu-chat-1", "Menu test", "Hello")]);

        let (pal, _, _) = aiden_desktop::hosts::kit(app.state());

        app.click_button("Organize sidebar");
        app.h.hover(&format!("{ORGANIZE_MENU}-view-recent"));
        app.h.settle();
        app.pump();
        let recent = menu_row(&app, &format!("{ORGANIZE_MENU}-view-recent"));
        assert!(
            same_color(recent.fill, pal.fill_accent.rest),
            "expected accent fill in dark={dark}, got {:?}",
            recent.fill
        );
        let bg = hex_of(recent.fill);
        let recent_ink_color = menu_row_text_color(&app, &format!("{ORGANIZE_MENU}-view-recent"));
        let ink = hex_of(recent_ink_color);
        assert!(contrast_ratio(&ink, &bg) >= 4.5, "contrast {ink} on {bg} in dark={dark}");
        if dark {
            assert!(same_color(recent_ink_color, rune::Color::WHITE), "dark highlighted ink must be white");
        }
        let recent_icons = menu_row_icon_colors(&app, &format!("{ORGANIZE_MENU}-view-recent"));
        assert!(!recent_icons.is_empty(), "Recent row draws its glyph");
        assert!(recent_icons.iter().all(|c| same_color(*c, recent_ink_color)), "icons follow row ink color");
        app.press("Escape");

        let row_btn = app.button("Menu test").expect("menu chat row");
        let (rx, ry) = row_btn.center();
        app.h.rt.pointer_move(rx, ry);
        app.pump();
        app.click_button("More for Menu test");
        app.h.settle();
        let delete_idle_ink = menu_row_text_color(&app, &format!("{ROW_MENU}-delete"));
        app.h.hover(&format!("{ROW_MENU}-delete"));
        app.h.settle();
        app.pump();
        let delete_hot = menu_row(&app, &format!("{ROW_MENU}-delete"));
        assert!(
            same_color(delete_hot.fill, pal.fill_danger.rest),
            "expected danger fill in dark={dark}, got {:?}",
            delete_hot.fill
        );
        let hot_bg = hex_of(delete_hot.fill);
        let hot_ink_color = menu_row_text_color(&app, &format!("{ROW_MENU}-delete"));
        let hot_ink = hex_of(hot_ink_color);
        assert!(delete_idle_ink.r > delete_idle_ink.g && delete_idle_ink.r > delete_idle_ink.b, "red at rest");
        assert!(contrast_ratio(&hot_ink, &hot_bg) >= 4.5, "delete contrast {hot_ink} on {hot_bg}");
        if dark {
            assert!(same_color(hot_ink_color, rune::Color::WHITE), "dark destructive ink must be white");
        }
        app.press("Escape");
    }
}

/// ts: manual workspace order moves by keyboard and drag and persists
#[test]
fn manual_workspace_order_moves_by_keyboard_and_drag_and_persists() {
    let mut app = launched();
    app.h.update(|s, _| {
        aiden_desktop::workspaces::create(s, "Manual order one", None).expect("create manual ws 1");
        aiden_desktop::workspaces::create(s, "Manual order two", None).expect("create manual ws 2");
        s.reload_workspaces();
        s.sync();
    });
    app.pump();

    let order = |a: &AppHarness| -> Vec<String> {
        let mut items: Vec<(f32, String)> = a
            .all("button")
            .into_iter()
            .filter_map(|b| {
                let name = b.name()?.strip_prefix("Actions for ")?.to_owned();
                Some((b.info.rect[1], name))
            })
            .collect();
        items.sort_by(|x, y| x.0.total_cmp(&y.0));
        items.into_iter().map(|(_, n)| n).collect()
    };
    assert_eq!(order(&app).len(), 3);

    app.click_button("Organize sidebar");
    app.click_role("menuitemradio", "Manual");
    app.h.settle();

    let initial = order(&app);
    let [first, second, third] = [initial[0].clone(), initial[1].clone(), initial[2].clone()];

    let first_actions = app.button(&format!("Actions for {first}")).expect("first workspace actions");
    let (fx, fy) = first_actions.center();
    app.h.rt.pointer_move(fx, fy);
    app.pump();
    app.click_button(&format!("Actions for {first}"));
    app.h.settle();
    assert!(app.is_disabled("menuitem", "Move up"));
    app.click_role("menuitem", "Move down");
    app.h.settle();
    app.pump();
    assert_eq!(order(&app), [second.clone(), first.clone(), third.clone()]);

    let third_actions = app.button(&format!("Actions for {third}")).expect("third workspace actions");
    let (tx, ty) = third_actions.center();
    app.h.rt.pointer_move(tx, ty);
    app.pump();
    app.click_button(&format!("Actions for {third}"));
    assert!(app.is_disabled("menuitem", "Move down"));
    app.press("Escape");

    // Drag third header above second header and verify persistence across relaunch.
    let src = app
        .all("button")
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n == format!("Collapse {third}") || n == format!("Expand {third}")))
        .expect("drag source");
    let dst = app
        .all("button")
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n == format!("Collapse {second}") || n == format!("Expand {second}")))
        .expect("drag target");
    let (sx, sy) = src.center();
    let dx = dst.info.rect[0] + 20.0;
    let dy = dst.info.rect[1] + 2.0;
    app.h.rt.pointer_move(sx, sy);
    app.h.rt.pointer_down(sx, sy);
    app.h.rt.pointer_move(dx, dy);
    app.h.rt.pointer_up(dx, dy);
    app.pump();
    assert_eq!(order(&app), [third.clone(), second.clone(), first.clone()]);

    let relaunched = app.relaunch();
    assert_eq!(order(&relaunched), [third, second, first]);
}

/// ts: approvals chip arrows move focus and explicit keys commit
#[test]
fn approvals_chip_arrows_move_focus_and_explicit_keys_commit() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    set_workspace_approval_mode(&mut app, &ws, "never");

    app.wait_until("Approvals: Never ask chip", |a| a.starting_with("button", "Approvals: Never ask").is_some());
    app.h.focus("composer-attach");
    app.press("Tab");
    assert!(app.starting_with("button", "Approvals: Never ask").unwrap().info.focused);
    app.click_starting("button", "Approvals: Never ask");
    app.wait_until("Approvals radiogroup opens", |a| a.role("radiogroup", "Approvals").is_some());
    assert!(app.has_text_containing(
        "Runs commands, changes files and uses Computer Use without asking. Your block rules and hooks apply."
    ));
    // Clicking the already-selected mode dismisses without a change and returns focus to composer.
    app.click_role("radio", "Approvals: Never ask");
    app.wait_until("Clicking already-selected closes to composer", |a| {
        a.role("radiogroup", "Approvals").is_none()
            && a.h.focused_node().is_some_and(|n| n.key().ends_with(COMPOSER_INPUT_KEY))
    });
    app.click_starting("button", "Approvals: Never ask");
    app.wait_until("Approvals radiogroup reopens", |a| a.role("radiogroup", "Approvals").is_some());
    app.h.focus("composer-approvals-opt-never");
    app.pump();

    // Arrows move focus without changing checked state; Enter/Space commits.
    app.press("ArrowUp");
    assert!(app.role("radio", "Approvals: Ask").is_some_and(|n| n.info.focused));
    assert!(app.has_state("radio", "Approvals: Never ask", "checked"));
    app.press("Enter");
    assert!(app.has_state("radio", "Approvals: Ask", "checked"));

    app.press("ArrowDown");
    assert!(app.role("radio", "Approvals: Never ask").is_some_and(|n| n.info.focused));
    assert!(app.has_state("radio", "Approvals: Ask", "checked"));
    app.press(" ");
    assert!(app.has_state("radio", "Approvals: Never ask", "checked"));

    app.press("ArrowDown");
    assert!(app.starting_with("radio", "Approvals: Use Settings").is_some_and(|n| n.info.focused));
    assert!(app.has_state("radio", "Approvals: Never ask", "checked"));
    app.press("Escape");
    app.wait_until("Approvals radiogroup closes to composer", |a| {
        a.role("radiogroup", "Approvals").is_none()
            && a.h.focused_node().is_some_and(|n| n.key().ends_with(COMPOSER_INPUT_KEY))
    });

    app.click_starting("button", "Approvals: Never ask");
    app.click_starting("radio", "Approvals: Use Settings");
    app.wait_until("Approvals chip hides after Use Settings", |a| a.starting_with("button", "Approvals:").is_none());
}

/// ts: composer footer controls share one row and collapse instead of wrapping
#[test]
fn composer_footer_controls_share_one_row_and_collapse_instead_of_wrapping() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    set_workspace_permission(&mut app, &ws, "full");

    for width in [900.0, 600.0, 520.0, 420.0] {
        app.resize((width, 800.0));
        app.h.settle();
        app.pump();
        let attach = app.button("Attach files or images").unwrap();
        let perm = app.starting_with("button", "Approvals:").unwrap();
        let model = app.starting_with("button", "Selected model:").unwrap();
        let send = app.composer_primary_button().unwrap();
        let centers: Vec<f32> = [&attach, &perm, &model, &send].iter().map(|n| n.center().1).collect();
        let spread = centers.iter().copied().fold(f32::NEG_INFINITY, f32::max)
            - centers.iter().copied().fold(f32::INFINITY, f32::min);
        assert!(spread <= 4.0, "footer controls share one row at {width}px, spread {spread}");
        assert!(attach.info.rect[0] + attach.info.rect[2] <= perm.info.rect[0] + 0.5);
        assert!(perm.info.rect[0] + perm.info.rect[2] <= model.info.rect[0] + 0.5);
        assert!(model.info.rect[0] + model.info.rect[2] <= send.info.rect[0] + 0.5);
        if width <= 520.0 {
            assert!(
                perm.info.rect[2] < 48.0,
                "approvals chip collapses label at {width}px (shell_width={}, rect={:?})",
                app.state().composer.shell_width,
                perm.info.rect
            );
        } else {
            assert!(perm.info.rect[2] > 60.0, "approvals chip keeps label at {width}px");
        }
    }
}

/// ts: composer selector menus use opaque theme surfaces on hover and keyboard focus
#[test]
fn composer_selector_menus_use_opaque_theme_surfaces_on_hover_and_keyboard_focus() {
    for dark in [false, true] {
        let mut app = AppHarness::launch(Options { dark, ..Options::default().with_workspace("Aiden E2E workspace") });
        app.finish_lm_studio_onboarding();
        let ws = active_workspace_id(&app);
        set_workspace_permission(&mut app, &ws, "full");

        let (pal, _, _) = aiden_desktop::hosts::kit(app.state());
        assert!((pal.popover.a - 1.0).abs() < 0.01, "theme popover surface must be opaque");

        // Click-opened menu uses the opaque theme popover fill (`#1128` moved Approvals from hover to click/keyboard).
        app.click_starting("button", "Approvals: Never ask");
        let group = app.role("radiogroup", "Approvals").expect("approvals radiogroup on click");
        assert!(
            same_color(group.info.fill, pal.popover),
            "click fill {:?} != popover {:?} in dark={dark}",
            group.info.fill,
            pal.popover
        );
        app.press("Escape");
        app.h.rt.pointer_move(1.0, 1.0);
        app.pump();

        // Keyboard-opened menu (focus + Enter) also uses the opaque theme popover fill.
        let chip_key = app.starting_with("button", "Approvals: Never ask").expect("approvals chip").key().to_owned();
        app.h.focus(&chip_key);
        app.pump();
        app.press("Enter");
        let group = app.role("radiogroup", "Approvals").expect("approvals radiogroup on focus/Enter");
        assert!(
            same_color(group.info.fill, pal.popover),
            "focus fill {:?} != popover {:?} in dark={dark}",
            group.info.fill,
            pal.popover
        );
        app.press("Escape");
    }
}

/// ts: holding Command reveals chat shortcuts and typing outside a field lands in the composer
#[test]
fn holding_command_reveals_chat_shortcuts_and_typing_outside_a_field_lands_in_the_composer() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    seed_chats(&mut app, &ws, &[("hold-1", "First hold", "One"), ("hold-2", "Second hold", "Two")]);

    // Holding Command/Ctrl reveals ⌘1 / ⌘2 after SHORTCUT_REVEAL_DELAY_MS.
    send_primary_modifier_hold(&mut app, true);
    app.advance_clock(SHORTCUT_REVEAL_DELAY_MS as u64 - 100);
    assert!(shortcut_hints(&app).is_empty());
    app.advance_clock(150);
    let expected = if Platform::current() == Platform::MacOs { vec!["⌘1", "⌘2"] } else { vec!["Ctrl+1", "Ctrl+2"] };
    assert_eq!(shortcut_hints(&app), expected);

    // Releasing clears hints.
    send_primary_modifier_hold(&mut app, false);
    app.wait_until("hints cleared on release", |a| shortcut_hints(a).is_empty());

    // Quick chord navigates without flashing badges (hold-2 is newest -> ⌘1).
    app.press("mod+1");
    app.wait_until("chat opened", |a| a.has_text("Two"));
    assert!(shortcut_hints(&app).is_empty());

    // Typing when focus is outside any text field lands in the composer (Playwright types char by char).
    app.h.focus("sidebar-toggle");
    for ch in "hi there".chars() {
        app.type_text(&ch.to_string());
    }
    assert_eq!(app.state().composer.edit.text, "hi there");
    assert!(app.h.focused_node().is_some_and(|n| n.key().ends_with(COMPOSER_INPUT_KEY)));

    // A redirected "/" typed before existing draft text opens the slash palette at the restored caret.
    app.fill(COMPOSER_INPUT_KEY, " later");
    app.h.update(|s, tx| {
        s.composer.edit.set_caret(0);
        s.composer.edit.focused = false;
        tx.blur();
    });
    app.pump();
    app.type_text("/");
    assert!(app.h.focused_node().is_some_and(|n| n.key().ends_with(COMPOSER_INPUT_KEY)));
    assert_eq!(app.state().composer.edit.text, "/ later");
    assert_eq!(app.state().composer.edit.focus, 1);
    app.wait_until("Slash commands listbox from redirected /", |a| {
        a.role("listbox", "Slash commands").is_some() && a.starting_with("option", "Choose model").is_some()
    });
    app.press("Escape");
    app.fill(COMPOSER_INPUT_KEY, "hi there");

    // Space on a focused control activates it instead of landing in composer; typing on the
    // Agent Slider opens the model list with the key already in its filter.
    let picker = app.starting_with("button", "Selected model:").expect("model picker");
    let picker_key = picker.key().to_owned();
    app.h.focus(&picker_key);
    app.press(" ");
    app.wait_until("Agent Slider focused from Space", |a| {
        a.role("slider", "Agent Slider").is_some_and(|n| n.info.focused)
    });
    app.type_text("z");
    app.type_text("z");
    app.wait_until("Chat model filter holds zz", |a| {
        a.role("combobox", "Chat model").is_some_and(|n| n.info.focused)
            && a.state().models_ui.popover.list.search.text == "zz"
    });
    assert_eq!(app.state().composer.edit.text, "hi there");
    app.press("Escape");
    app.press("Escape");

    // Space on sidebar toggle activates it instead of landing in composer.
    app.h.focus(aiden_shell::split::TOGGLE_KEY);
    app.press(" ");
    assert_eq!(app.state().composer.edit.text, "hi there");
    app.press("mod+b");
}

/// ts: an Agent Slider stop sets the model the next message runs on
#[test]
fn an_agent_slider_stop_sets_the_model_the_next_message_runs_on() {
    let opts = Options {
        catalog: Some(vec!["aiden-e2e-default".to_owned(), "aiden-e2e-second".to_owned()]),
        ..Options::default().with_workspace("Aiden E2E workspace")
    };
    let mut app = AppHarness::launch(opts);
    app.finish_lm_studio_onboarding();

    let picker = app.starting_with("button", "Selected model:").expect("model picker");
    app.h.click_node(&picker);
    app.wait_until("Agent Slider opens", |a| a.role("slider", "Agent Slider").is_some());
    let home_label = app
        .state()
        .agent_slider
        .as_ref()
        .and_then(|s| s.stops.iter().find(|st| st.id == s.home_stop_id))
        .map(|st| st.label.as_str());
    assert_eq!(home_label, Some("Balanced"));

    // Smart stop (index 2) has no model yet -> choosing it prompts for a model for Smart.
    app.click_key("agent-slider-stop-2");
    app.wait_until("Choose a model for Smart", |a| a.role("heading", "Choose a model for Smart").is_some());
    app.click_starting("option", "aiden-e2e-second");
    app.wait_until("Smart stop assigned", |a| {
        a.starting_with("button", "Selected model:")
            .and_then(|b| b.name().map(str::to_owned))
            .is_some_and(|n| n.contains("Smart on the Agent Slider"))
    });

    let prompt = "Agent Slider test: which model answers this?";
    let scenario =
        ToolScenario { prompt: prompt.to_owned(), calls: Vec::new(), final_text: "The Smart stop model.".to_owned() };
    let _reply = app.provider.enqueue_tool_scenario(scenario).expect("enqueue scenario");
    app.send(prompt);
    app.wait_for_reply("The Smart stop model.");
    let req = app.provider.requests().into_iter().last().expect("completion request");
    assert_eq!(req.body.get("model").and_then(Value::as_str), Some("aiden-e2e-second"));
}

/// ts: sent user prompts can be selected with the pointer
#[test]
fn sent_user_prompts_can_be_selected_with_the_pointer() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    seed_chats(&mut app, &ws, &[("sel-chat", "Selection demo", "Opened palette-chat-first")]);
    app.press("mod+1");
    app.wait_until("prompt visible", |a| a.has_text("Opened palette-chat-first"));

    let prompt_el = app
        .h
        .elements()
        .into_iter()
        .find(|e| !e.inert && e.text.as_deref() == Some("Opened palette-chat-first"))
        .expect("prompt element");
    let [x, y, w, h] = prompt_el.rect;
    let mid_y = y + h / 2.0;
    app.h.rt.pointer_move(x + 1.0, mid_y);
    app.h.rt.pointer_down(x + 1.0, mid_y);
    app.h.rt.pointer_move(x + w - 1.0, mid_y);
    app.h.rt.pointer_up(x + w - 1.0, mid_y);
    app.pump();

    let (_selected_key, range) = app.h.rt.text_selection().expect("pointer drag selects sent user prompt");
    let selected = &"Opened palette-chat-first"[range];
    assert!(selected.len() > "Opened palette-chat-first".len() / 2, "selected: {selected:?}");
    assert!("Opened palette-chat-first".contains(selected.trim()), "selected: {selected:?}");
}

/// ts: chats can be moved between, opened from their menu and deleted from the keyboard alone
#[test]
fn chats_can_be_moved_between_opened_from_their_menu_and_deleted_from_the_keyboard_alone() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    seed_chats(
        &mut app,
        &ws,
        &[("kb-second", "Second chat", "Opened kb-second"), ("kb-first", "First chat", "Opened kb-first")],
    );
    app.press("mod+1");
    app.wait_until("first chat open", |a| a.has_text("Opened kb-first"));
    app.press("mod+2");
    app.wait_until("second chat open", |a| a.has_text("Opened kb-second"));

    // Cmd+[ and Cmd+] walk history even from composer.
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("mod+[");
    app.wait_until("back to first chat", |a| a.has_text("Opened kb-first"));
    app.press("mod+]");
    app.wait_until("forward to second chat", |a| a.has_text("Opened kb-second"));

    // Shift+F10 on open chat row opens context menu; Escape dismisses.
    app.h.focus(&aiden_shell::sidebar::chat_key("kb-second"));
    press_fn(&mut app, 10, true);
    app.wait_until("row menu visible", |a| {
        a.role("menuitem", "Rename").is_some() && a.role("menuitem", "Delete").is_some()
    });
    app.press("Escape");
    app.wait_until("row menu closes", |a| a.role("menuitem", "Delete").is_none());

    // Tab reaches the row's ••• button; Enter opens the menu -> ArrowDown -> Delete -> Escape cancels -> Space deletes.
    let kb_row = aiden_shell::sidebar::chat_key("kb-second");
    let kb_more = aiden_shell::chat_row::ChatRow::<aiden_desktop::App>::more_key(&kb_row);
    app.h.focus(&kb_row);
    app.press("Tab");
    assert!(app.h.focused_node().is_some_and(|n| n.key().ends_with(&kb_more)));
    app.press("Enter");
    app.wait_until("row menu from More button", |a| a.role("menuitem", "Delete").is_some());
    app.press("ArrowDown");
    app.press("Enter");
    app.wait_until("Delete alertdialog", |a| a.role("alertdialog", "Delete this chat?").is_some());
    app.press("Escape");
    app.wait_until("Delete alertdialog cancels", |a| a.role("alertdialog", "Delete this chat?").is_none());
    assert!(app.has_text("Opened kb-second"));

    app.h.focus(&kb_more);
    app.press("Enter");
    app.wait_until("row menu visible again", |a| a.role("menuitem", "Delete").is_some());
    app.press("ArrowDown");
    app.press("Enter");
    app.wait_until("Delete alertdialog again", |a| a.role("alertdialog", "Delete this chat?").is_some());
    app.press("Tab");
    app.press(" ");
    app.wait_until("kb-second removed", |a| {
        a.button("Second chat").is_none() && !Path::new(&a.paths().user_data.join("chats/kb-second.json")).exists()
    });
}

/// ts: F6 moves between areas, arrows move through the chat list, and Command+F finds text in the chat
#[test]
fn f6_moves_between_areas_arrows_move_through_chat_list() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    seed_chats(
        &mut app,
        &ws,
        &[("f6-second", "Second F6", "Opened f6-second"), ("f6-first", "First F6", "Opened f6-first")],
    );
    app.press("mod+1");
    app.wait_until("f6-first open", |a| a.has_text("Opened f6-first"));

    // Shift+F6: composer -> Conversation -> Sidebar open chat.
    app.h.focus(COMPOSER_INPUT_KEY);
    press_fn(&mut app, 6, true);
    assert!(app.role("region", "Conversation").is_some_and(|n| n.info.focused));
    press_fn(&mut app, 6, true);
    assert!(app.h.focused_node().is_some_and(|n| n.key().ends_with(&aiden_shell::sidebar::chat_key("f6-first"))));

    // ArrowDown moves roving stop to next chat; Enter opens it.
    app.press("ArrowDown");
    assert!(app.h.focused_node().is_some_and(|n| n.key().ends_with(&aiden_shell::sidebar::chat_key("f6-second"))));
    app.press("Enter");
    app.wait_until("f6-second opens", |a| a.has_text("Opened f6-second"));

    // F6 cycles sidebar -> Conversation -> composer.
    app.h.focus(&aiden_shell::sidebar::chat_key("f6-second"));
    press_fn(&mut app, 6, false);
    assert!(app.role("region", "Conversation").is_some_and(|n| n.info.focused));
    press_fn(&mut app, 6, false);
    assert!(app.h.focused_node().is_some_and(|n| n.key().ends_with(COMPOSER_INPUT_KEY)));
}

/// ts: the chat list searches by typing, selects a run with Shift+arrows and deletes it from the bulk bar
#[test]
fn chat_list_searches_by_typing_selects_with_shift_arrows_and_deletes_from_bulk_bar() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    seed_chats(
        &mut app,
        &ws,
        &[
            ("col-3", "Nova review", "Opened Nova review"),
            ("col-2", "Mike draft", "Opened Mike draft"),
            ("col-1", "Lima notes", "Opened Lima notes"),
            ("col-0", "Kilo plan", "Opened Kilo plan"),
        ],
    );
    app.press("mod+1");
    app.wait_until("Kilo plan opened", |a| a.has_text("Opened Kilo plan"));

    app.h.focus(COMPOSER_INPUT_KEY);
    press_fn(&mut app, 6, true);
    press_fn(&mut app, 6, true);
    assert!(app.h.focused_node().is_some_and(|n| n.key().ends_with(&aiden_shell::sidebar::chat_key("col-0"))));

    // Typeahead moves to Mike draft without landing in the composer.
    app.type_text("m");
    assert!(app.h.focused_node().is_some_and(|n| n.key().ends_with(&aiden_shell::sidebar::chat_key("col-2"))));
    assert!(app.state().composer.edit.text.is_empty());

    // Shift+ArrowDown selects Mike + Nova -> Escape clears -> Shift+ArrowUp re-selects -> bulk Delete.
    app.press("shift+ArrowDown");
    app.wait_until("2 selected bar", |a| a.role("group", "Selected chats").is_some() && a.has_text("2 selected"));
    app.press("Escape");
    assert!(app.role("group", "Selected chats").is_none());
    app.press("shift+ArrowUp");
    assert!(app.has_text("2 selected"));

    app.click_button("Delete");
    app.wait_until("Delete 2 chats? dialog", |a| a.role("alertdialog", "Delete 2 chats?").is_some());
    assert!(app.has_text_containing("Mike draft") && app.has_text_containing("Nova review"));
    app.click_button("Delete");
    app.wait_until("both chats deleted", |a| a.button("Mike draft").is_none() && a.button("Nova review").is_none());
    assert!(app.h.focused_node().is_some_and(|n| n.key().ends_with(&aiden_shell::sidebar::chat_key("col-1"))));
}

/// ts: saved focus-navigation shortcuts take priority and disabling restores the built-in key
#[test]
fn saved_focus_navigation_shortcuts_take_priority_and_disabling_restores_built_in_key() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    seed_chats(&mut app, &ws, &[("prio-1", "Priority chat", "Opened prio-1")]);
    app.press("mod+1");

    for (binding, chord) in [("Alt+Up", "alt+ArrowUp"), ("Shift+F6", "shift+F6")] {
        app.h.update(|s, _| {
            menu::save_keybinding_override(
                s,
                KeybindingMutation::Bind {
                    command_id: CommandId::ModelChange,
                    binding: binding.to_owned(),
                    replace: false,
                },
            )
            .expect("save override");
        });
        app.h.focus(COMPOSER_INPUT_KEY);
        if chord == "shift+F6" {
            press_fn(&mut app, 6, true);
        } else {
            app.press(chord);
        }
        // `model.change` opens the command palette's model search (v0.2), focused.
        app.wait_until("the model search wins over the built-in key", |a| {
            a.role("combobox", "Search models").is_some_and(|n| n.info.focused)
        });
        app.press("Escape");
        app.press("Escape");
        app.wait_until("palette hidden", |a| a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());
    }

    app.h.update(|s, _| {
        menu::save_keybinding_override(
            s,
            KeybindingMutation::SetDisabled { command_id: CommandId::ModelChange, disabled: true },
        )
        .expect("disable override");
    });
    app.h.focus(COMPOSER_INPUT_KEY);
    press_fn(&mut app, 6, true);
    assert!(app.role("region", "Conversation").is_some_and(|n| n.info.focused));
    assert!(app.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());
}

/// ts: Command+/ lists every key, and the menu bar's Help, Go and Chat items show keys and grey out what can't run
#[test]
fn command_slash_lists_every_key_and_menu_bar_reflects_state() {
    let mut app = launched();
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("mod+/");
    app.wait_until("Keyboard shortcuts dialog opens", |a| a.role("dialog", "Keyboard shortcuts").is_some());
    assert!(app.role("heading", "Moving around").is_some());
    assert!(app.role("searchbox", "Search keyboard shortcuts").is_some_and(|n| n.info.focused));
    app.type_text("F6");
    let sheet_node = app.role("dialog", "Keyboard shortcuts").expect("shortcuts dialog");
    let matched: Vec<String> =
        app.within(&sheet_node.info.path, "listitem").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(matched, vec!["Next / previous area".to_owned()]);
    app.press("Escape");
    app.wait_until("Keyboard shortcuts closes back to composer", |a| {
        a.role("dialog", "Keyboard shortcuts").is_none()
            && a.h.focused_node().is_some_and(|n| n.key().ends_with(COMPOSER_INPUT_KEY))
    });

    let model = menu::template(app.state());
    let help = model
        .iter()
        .find(|n| n.role == Some(aiden_keymap::menu::MenuRole::Help) || n.label.as_deref() == Some("Help"))
        .unwrap();
    let kbd_item =
        help.submenu.as_deref().unwrap().iter().find(|n| n.label.as_deref() == Some("Keyboard Shortcuts")).unwrap();
    assert_eq!(kbd_item.accelerator.as_deref(), Some("Command+/"));
    let go = aiden_keymap::menu::MenuNode::find(&model, "Go").unwrap();
    assert!(go.submenu.as_deref().unwrap().iter().any(|n| n.label.as_deref() == Some("Back")));
    let chat = aiden_keymap::menu::MenuNode::find(&model, "Chat").unwrap();
    let stop_item = chat.submenu.as_deref().unwrap().iter().find(|n| n.label.as_deref() == Some("Stop Reply")).unwrap();
    assert!(!app.state().open_chat_busy(), "Stop Reply disabled with no active reply");
    assert_eq!(stop_item.command.map(|(id, _)| id), Some(CommandId::ChatStop));

    // Choosing Keyboard Shortcuts through the menu dispatch opens the same dialog, and "Change keys…"
    // opens Settings → Keyboard shortcuts (including the read-only Built-in keys group).
    app.h.update(|s, tx| {
        assert!(menu::popup_pick(s, "shortcuts.show", tx));
    });
    app.wait_until("shortcuts dialog from menu", |a| a.role("dialog", "Keyboard shortcuts").is_some());
    app.click_button("Change keys…");
    app.wait_until("Settings → Keyboard shortcuts opens", |a| {
        a.role("heading", "Preferences").is_some()
            && a.has_state("tab", "Keyboard shortcuts", "selected")
            && a.role("heading", "Built-in keys").is_some()
    });
}

/// ts: a long prompt wraps inside its column, folds behind a chevron, and copies in full from the bubble's corner
#[test]
fn long_prompt_wraps_folds_and_copies_in_full() {
    let mut app = launched();
    app.h.update(|s, _| {
        let mut cfg = s.appearance.clone();
        cfg.reduce_motion = aiden_theme::ReduceMotionPref::On;
        SettingsHost::save_appearance(s, &cfg).expect("save appearance");
    });
    app.resize((1000.0, 760.0));
    let token = format!("umbrelmcp_{}", "63d71902b67b06ef".repeat(8));
    let mut lines = vec![format!("Add my Umbrel. Bearer {token}.")];
    for i in 1..=60 {
        lines.push(format!("Step {i}: check the server."));
    }
    lines.push("END-OF-PROMPT".to_owned());
    let prompt = lines.join("\n");
    let clipboard = rune::clipboard::memory();
    app.h.rt.use_clipboard(&clipboard);
    app.send(&prompt);

    app.wait_until("Show full message toggle", |a| a.button("Show full message").is_some());
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let bubble = app
        .h
        .elements()
        .into_iter()
        .find(|e| !e.inert && e.key.as_deref().is_some_and(|k| k.ends_with("-bubble")))
        .expect("user message bubble");
    let bubble_key = bubble.key.clone().expect("bubble key");
    let footer_col = app.h.by_key("chat-footer-column").expect("chat column");
    assert!(bubble.rect[0] >= footer_col.info.rect[0] - 0.5, "bubble stays inside column left");
    assert!(
        bubble.rect[0] + bubble.rect[2] <= footer_col.info.rect[0] + footer_col.info.rect[2] + 0.5,
        "bubble stays inside column right"
    );
    let folded_h = bubble.rect[3];

    app.click_button("Show full message");
    app.wait_until("Show less after expand", |a| a.button("Show less").is_some());
    let expanded_h = app.h.by_key(&bubble_key).expect("expanded bubble").info.rect[3];
    assert!(expanded_h > folded_h + 60.0, "expanded height {expanded_h} should exceed folded {folded_h}");

    app.click_button("Show less");
    app.wait_until("Show full message after collapse", |a| a.button("Show full message").is_some());
    let collapsed_h = app.h.by_key(&bubble_key).expect("collapsed bubble").info.rect[3];
    assert!((collapsed_h - folded_h).abs() <= 2.0, "collapsed height {collapsed_h} should return to {folded_h}");

    // First Copy message belongs to the user prompt; verify corner location and full prompt copied.
    let bubble_box = app.h.by_key(&bubble_key).expect("user bubble").info.rect;
    let copy = app.button("Copy message").expect("Copy message button");
    let copy_box = copy.info.rect;
    assert!(
        (bubble_box[0] + bubble_box[2]) - (copy_box[0] + copy_box[2]) <= 16.0,
        "Copy sits near bubble right edge: bubble={bubble_box:?}, copy={copy_box:?}"
    );
    assert!(
        copy_box[1] - bubble_box[1] <= 16.0,
        "Copy sits near bubble top edge: bubble={bubble_box:?}, copy={copy_box:?}"
    );
    app.h.click_node(&copy);
    app.pump();
    assert!(app.state().transcript_ui.copied.is_some());
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some(prompt.as_str()));
}

/// ts: @ in the composer picks a workspace file into one chip that Backspace removes whole
#[test]
fn at_mention_picks_workspace_file_into_chip_that_backspace_removes() {
    let mut app = launched();
    std::fs::write(app.workspace_dir().join("mention-target.md"), "# Notes\n").unwrap();

    app.fill(COMPOSER_INPUT_KEY, "see @mention-ta");
    app.wait_until("Workspace files listbox", |a| a.role("listbox", "Workspace files").is_some());
    app.press("Escape");
    app.wait_until("Workspace files hidden", |a| a.role("listbox", "Workspace files").is_none());
    assert_eq!(app.state().composer.edit.text, "see @mention-ta");

    app.fill(COMPOSER_INPUT_KEY, "");
    app.fill(COMPOSER_INPUT_KEY, "see @mention-ta");
    app.wait_until("mention-target.md option", |a| a.starting_with("option", "mention-target.md").is_some());
    app.press("Enter");
    app.wait_until("Mentioned files chip list", |a| {
        a.role("listbox", "Workspace files").is_none()
            && a.role("list", "Mentioned files").is_some()
            && a.state().composer.edit.text == "see "
    });
    assert!(app.h.focused_node().is_some_and(|n| n.key().ends_with(COMPOSER_INPUT_KEY)));
    let chips = app.role("list", "Mentioned files").expect("Mentioned files list");
    assert!(
        app.within(&chips.info.path, "listitem")
            .iter()
            .any(|n| n.name() == Some("@mention-target.md") || app.has_text("@mention-target.md"))
    );

    app.press("Home");
    app.press("Backspace");
    app.wait_until("mention chip removed", |a| a.role("list", "Mentioned files").is_none());
    assert_eq!(app.state().composer.edit.text, "see ");
}

/// ts: ↑ in an empty composer shows message history with each previous reply and recalls prompts
#[test]
fn up_arrow_in_empty_composer_shows_message_history_and_recalls_prompts() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    std::fs::create_dir_all(app.paths().user_data.join("chats")).expect("create chats dir");
    let id = app
        .state()
        .services
        .chats
        .create(NewChat {
            id: Some("history-chat-1".into()),
            title: Some("History demo".into()),
            workspace_id: Some(ws),
            ..Default::default()
        })
        .unwrap()
        .get("id")
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    for msg in [
        json!({ "role": "user", "content": "Plan the release" }),
        json!({ "role": "assistant", "content": "First reply with milestones." }),
        json!({ "role": "user", "content": "Make it shorter" }),
        json!({ "role": "assistant", "content": "Compact two-step release summary." }),
    ] {
        app.state().services.chats.append_message(&id, &msg, AppendMeta::default()).unwrap();
    }
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.press("mod+1");
    app.wait_until("seeded chat opened", |a| a.has_text("First reply with milestones."));

    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("ArrowUp");
    app.wait_until("Message history listbox opens", |a| a.role("listbox", "Message history").is_some());
    assert_eq!(app.state().composer.edit.text, "Make it shorter");
    assert!(app.has_text("Previous reply"));
    assert!(app.has_text_containing("Compact two-step release summary."));

    app.press("ArrowUp");
    assert_eq!(app.state().composer.edit.text, "Plan the release");
    assert!(app.has_text_containing("First reply with milestones."));

    app.press("Escape");
    app.wait_until("Message history hidden & composer cleared", |a| {
        a.role("listbox", "Message history").is_none() && a.state().composer.edit.text.is_empty()
    });

    app.press("ArrowUp");
    app.press("ArrowUp");
    app.press("Enter");
    assert!(app.role("listbox", "Message history").is_none());
    assert_eq!(app.state().composer.edit.text, "Plan the release");
    assert!(app.h.focused_node().is_some_and(|n| n.key().ends_with(COMPOSER_INPUT_KEY)));
}

/// rust-only (feeds TS `chat-title-reveal`): auto-title updates emit `TitleReveal` and clear after delay
#[test]
fn title_reveal_plays_on_auto_title_and_clears_after_delay() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    seed_chats(&mut app, &ws, &[("reveal-1", "New chat", "Sketch the pricing table")]);
    app.state().services.chats.replace_auto_title("reveal-1", "New chat", "Pricing table sketch", None).unwrap();
    app.wait_until("title_reveal set", |a| {
        a.state().title_reveal.as_ref().is_some_and(|r| r.chat_id == "reveal-1" && r.title == "Pricing table sketch")
    });
    let total_ms = u64::from(CHAT_TITLE_FADE_OUT_MS + CHAT_TITLE_REVEAL_DURATION_MS + 50);
    app.advance_clock(total_ms + 20);
    assert!(app.state().title_reveal.is_none());
}

/// rust-only (Step 2 overlay layout, Step 3 live-work rejection & Step 1 FocusRegion): composer overlays scrollport and delete refuses a chat with a live run
#[test]
fn delete_refuses_live_chat_and_f6_regions_cover_chat_and_composer() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    seed_chats(&mut app, &ws, &[("live-1", "Live chat", "Run")]);
    let regions: Vec<FocusRegion> =
        aiden_shell::host::SidebarHost::regions(app.state()).into_iter().map(|r| r.region).collect();
    assert_eq!(regions, vec![FocusRegion::Composer, FocusRegion::Chat]);

    // Simulate a live turn on live-1 and confirm delete_chat refuses it cleanly + transcript runs under composer.
    let stream = app.provider.enqueue_streamed_reply("Hold live reply").expect("stream");
    app.press("mod+1");
    app.wait_until("transcript scrollport overlaid by footer", |a| {
        let scroll = a.h.by_key(aiden_feature_transcript::list::SCROLL_KEY);
        let footer = a.h.by_key("chat-footer");
        match (scroll, footer) {
            (Some(s), Some(f)) => {
                let s_bottom = s.info.rect[1] + s.info.rect[3];
                let f_bottom = f.info.rect[1] + f.info.rect[3];
                (s_bottom - f_bottom).abs() <= 2.0
            }
            _ => false,
        }
    });
    app.send("Hold live reply");
    app.wait_until("turn live", |a| !a.state().turns.live.is_empty());
    let chat_id = app.state().open_chat_id().unwrap().to_owned();
    let mut rejected = Ok(());
    app.h.update(|s, _| {
        rejected = aiden_shell::host::SidebarHost::delete_chat(s, &chat_id);
    });
    assert!(rejected.is_err(), "live chat delete must be rejected");
    stream.finish(false);
    app.wait_for_reply("Hold live reply");
}

/// ts: Inbox view orders chats by what is waiting on the user
#[test]
fn inbox_view_orders_chats_by_what_is_waiting_on_the_user() {
    let mut app = launched();
    let ws = active_workspace_id(&app);
    // Newest first by activity, so the Inbox order differs from recency.
    let chats = [
        ("attention-idle", "Idle chat", 1_800_000_400_000.0),
        ("attention-working", "Working chat", 1_800_000_300_000.0),
        ("attention-input", "Input chat", 1_800_000_200_000.0),
        ("attention-approval", "Approval chat", 1_800_000_100_000.0),
    ];
    app.h.update(|s, _| {
        s.sidebar.chats =
            chats.iter().map(|(id, title, at)| aiden_shell::host::SidebarChat::new(id, &ws, title, *at)).collect();
    });
    app.pump();

    app.click_button("Organize sidebar");
    app.wait_until("Organize menu", |a| a.role("menuitemradio", "Inbox (Beta)").is_some());
    app.click_role("menuitemradio", "Inbox (Beta)");
    app.wait_until("Organize menu closed", |a| a.role("menu", "Organize sidebar").is_none());

    let earlier = app.role("group", "Earlier").expect("Earlier group");
    assert!(
        app.within(&earlier.info.path, "button")
            .iter()
            .any(|n| n.name().is_some_and(|name| name.contains("Approval chat"))),
        "Approval chat starts in Earlier"
    );

    // Hovering the Inbox list freezes its order.
    app.h.hover(aiden_shell::sidebar::INBOX_VIEW_KEY);
    app.pump();
    assert!(app.state().shell.inbox_frozen, "Inbox freezes on hover");

    // Activity changes arrive while frozen: rows show their new status but hold their places.
    app.h.update(|s, _| {
        for c in &mut s.sidebar.chats {
            c.state = match c.id.as_str() {
                "attention-working" => aiden_shared::chat_row_state::ChatRowState::Working,
                "attention-approval" => aiden_shared::chat_row_state::ChatRowState::NeedsApproval,
                "attention-input" => aiden_shared::chat_row_state::ChatRowState::NeedsInput,
                _ => aiden_shared::chat_row_state::ChatRowState::Idle,
            };
        }
    });
    app.pump();
    let earlier = app.role("group", "Earlier").expect("Earlier group");
    assert!(
        app.h
            .elements()
            .iter()
            .any(|e| !e.inert && e.path.starts_with(&earlier.info.path) && e.text.as_deref() == Some("Approval")),
        "Approval status shown in Earlier while frozen"
    );
    assert!(app.role("group", "Needs you").is_none(), "Needs you group stays absent while frozen");

    // Moving pointer away releases the freeze: Needs you (Approval before Question), Earlier, Working.
    app.h.rt.pointer_move(900.0, 400.0);
    app.pump();
    assert!(!app.state().shell.inbox_frozen, "Inbox unfreezes when pointer leaves");

    let needs_you = app.role("group", "Needs you").expect("Needs you group");
    let statuses: Vec<String> = app
        .h
        .elements()
        .iter()
        .filter(|e| !e.inert && e.path.starts_with(&needs_you.info.path))
        .filter_map(|e| e.text.clone())
        .filter(|t| t == "Approval" || t == "Question")
        .collect();
    assert!(
        statuses.len() == 2 && statuses[0].starts_with("Approval") && statuses[1].starts_with("Question"),
        "Needs you statuses read Approval then Question: {statuses:?}"
    );
    let earlier = app.role("group", "Earlier").expect("Earlier group");
    let working = app.role("group", "Working").expect("Working group");
    assert!(needs_you.info.rect[1] < earlier.info.rect[1], "Needs you above Earlier");
    assert!(earlier.info.rect[1] < working.info.rect[1], "Earlier above Working");

    let model = aiden_shell::sidebar::SidebarModel::of(app.state());
    let section_labels: Vec<&str> = model.sections.iter().map(|s| s.label.as_str()).collect();
    assert_eq!(section_labels, vec!["Needs you", "Earlier", "Working"]);
    let needs_ids: Vec<&str> = model.sections[0].chats.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(needs_ids, vec!["attention-approval", "attention-input"]);
    let earlier_ids: Vec<&str> = model.sections[1].chats.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(earlier_ids, vec!["attention-idle"]);
    let working_ids: Vec<&str> = model.sections[2].chats.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(working_ids, vec!["attention-working"]);
}

fn seed_palette_chats(app: &mut AppHarness) {
    let ws = active_workspace_id(app);
    std::fs::create_dir_all(app.paths().user_data.join("chats")).unwrap();
    for (id, body, at) in [
        ("palette-chat-first", "Opened palette-chat-first", 1_800_000_200_000.0),
        ("palette-chat-second", "Opened palette-chat-second", 1_800_000_100_000.0),
    ] {
        let chat = json!({
            "id": id,
            "workspaceId": ws,
            "title": "Repeated palette title",
            "createdAt": 1_800_000_000_000.0,
            "updatedAt": at,
            "messages": [
                { "id": format!("{id}-m1"), "role": "user", "content": body, "createdAt": at }
            ]
        });
        std::fs::write(app.paths().user_data.join("chats").join(format!("{id}.json")), aiden_json::to_string(&chat))
            .unwrap();
    }
    let idx = json!([
        {
            "id": "palette-chat-first",
            "workspaceId": ws,
            "title": "Repeated palette title",
            "createdAt": 1_800_000_000_000.0,
            "updatedAt": 1_800_000_200_000.0
        },
        {
            "id": "palette-chat-second",
            "workspaceId": ws,
            "title": "Repeated palette title",
            "createdAt": 1_800_000_000_000.0,
            "updatedAt": 1_800_000_100_000.0
        }
    ]);
    std::fs::write(app.paths().user_data.join("chats").join("index.json"), aiden_json::to_string(&idx)).unwrap();
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.pump();
}

/// `[role="option"][aria-selected="true"]` count (names may repeat, so read the tree).
fn selected_option_count(app: &AppHarness) -> usize {
    app.h
        .tree()
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| {
            n.get("role").and_then(|r| r.as_str()) == Some("option")
                && n.get("states")
                    .and_then(|s| s.as_array())
                    .is_some_and(|s| s.iter().any(|v| v.as_str() == Some("selected")))
        })
        .count()
}

fn toast_shown(app: &AppHarness, title: &str) -> bool {
    app.h.elements().iter().any(|e| !e.exiting && e.text.as_deref() == Some(title))
}

fn palette_options(app: &AppHarness) -> Vec<aiden_rune_test::Node> {
    let Some(list) = app.h.by_key("command-palette-list") else { return Vec::new() };
    app.within(&list.info.path, "option")
}

/// ts: command palette selects each chat with identical labels independently
#[test]
fn command_palette_selects_each_chat_with_identical_labels_independently() {
    use aiden_desktop::command_palette::{PALETTE_CONTENT_KEY, PALETTE_INPUT_KEY, items_for, resolved_selected_id};
    let mut app = launched();
    seed_palette_chats(&mut app);

    app.press("mod+k");
    app.wait_until("palette open", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_some());
    app.fill(PALETTE_INPUT_KEY, "Search chats");
    app.click_role("option", "Search chats");
    app.wait_until("Search chats mode", |a| a.role("combobox", "Search chats").is_some());

    // Chats match exact or 4+ char ID prefixes, not arbitrary ID substrings.
    for (q, n) in [("palette-chat", 2), ("chat-first", 0), ("chat-second", 0), ("palette-chat-second", 1)] {
        app.fill(PALETTE_INPUT_KEY, q);
        assert_eq!(palette_options(&app).len(), n, "query={q}");
    }

    app.fill(PALETTE_INPUT_KEY, "Repeated palette title");
    assert_eq!(palette_options(&app).len(), 2);
    let pal = app.state().command_palette.as_ref().unwrap();
    assert_eq!(
        resolved_selected_id(&items_for(app.state(), pal).0, pal.selected_id.as_deref()).as_deref(),
        Some("chat:palette-chat-first")
    );
    app.press("ArrowDown");
    assert_eq!(app.state().command_palette.as_ref().unwrap().selected_id.as_deref(), Some("chat:palette-chat-second"));
    // Live rename updates the search index while palette stays open.
    app.h.update(|s, _| {
        if let Some(c) = s.sidebar.chats.iter_mut().find(|c| c.id == "palette-chat-second") {
            c.title = "Zebra orchard renamed".to_owned();
            c.last_activity_at = 2_051_265_600_000.0; // 2035-01-01
        }
    });
    app.pump();
    assert_eq!(palette_options(&app).len(), 1);

    app.fill(PALETTE_INPUT_KEY, "Zebra orchard renamed");
    assert_eq!(palette_options(&app).len(), 1);
    app.fill(PALETTE_INPUT_KEY, "2035");
    assert_eq!(palette_options(&app).len(), 0, "chats do not match timestamp");
    app.fill(PALETTE_INPUT_KEY, "Zebra orchard renamed");
    app.press("Enter");
    app.wait_until("palette closed", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_none());
    assert_eq!(app.state().open_chat_id(), Some("palette-chat-second"));
    assert!(app.has_text("Opened palette-chat-second"));
}

/// ts: command palette selects same-named models from distinct provider identities
#[test]
fn command_palette_selects_same_named_models_from_distinct_provider_identities() {
    let mut app = launched();
    app.h.update(|s, _| {
        s.providers.list = ["zzq-provider-first", "zzq-provider-second"]
            .into_iter()
            .map(|id| aiden_provider_prefs::types::Provider {
                id: id.to_owned(),
                kind: "openai".to_owned(),
                label: "Repeated provider".to_owned(),
                base_url: "http://127.0.0.1:1234/v1".to_owned(),
                models: vec!["repeated-model".to_owned()],
                needs_key: false,
                has_key: false,
                ..Default::default()
            })
            .collect();
    });
    app.pump();

    app.press("mod+k");
    app.click_role("option", "Change model");
    app.wait_until("Search models", |a| a.role("combobox", "Search models").is_some());

    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "Repeated provider");
    assert_eq!(palette_options(&app).len(), 2);
    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "zzq-provider");
    assert_eq!(palette_options(&app).len(), 0, "provider id is not searchable");

    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "repeated-model");
    assert_eq!(palette_options(&app).len(), 2);
    app.press("ArrowDown");
    assert_eq!(
        app.state().command_palette.as_ref().unwrap().selected_id.as_deref(),
        Some("model:zzq-provider-second::repeated-model")
    );
    app.press("ArrowUp");
    assert_eq!(
        app.state().command_palette.as_ref().unwrap().selected_id.as_deref(),
        Some("model:zzq-provider-first::repeated-model")
    );
    app.press("ArrowDown");

    // Live provider rename preserves the selected model's stable identity.
    app.h.update(|s, _| {
        if let Some(p) = s.providers.list.iter_mut().find(|p| p.id == "zzq-provider-second") {
            p.label = "Renamed provider".to_owned();
        }
    });
    app.pump();
    assert_eq!(
        app.state().command_palette.as_ref().unwrap().selected_id.as_deref(),
        Some("model:zzq-provider-second::repeated-model")
    );
    assert!(app.has_text("Renamed provider"));
    app.press("Enter");
    app.wait_until("palette closed", |a| a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());
    assert_eq!(app.state().providers.selection.provider_id, "zzq-provider-second");
    assert_eq!(app.state().providers.selection.model, "repeated-model");
}

/// ts: command palette shows each model's and provider's own logo
#[test]
fn command_palette_shows_each_models_and_providers_own_logo() {
    let mut app = launched();
    app.h.update(|s, _| {
        s.providers.list = vec![
            aiden_provider_prefs::types::Provider {
                id: "zai".to_owned(),
                kind: "openai".to_owned(),
                label: "Z.AI".to_owned(),
                models: vec!["glm-5.3".to_owned()],
                needs_key: true,
                has_key: true,
                ..Default::default()
            },
            aiden_provider_prefs::types::Provider {
                id: "anthropic".to_owned(),
                kind: "openai".to_owned(),
                label: "Anthropic".to_owned(),
                models: vec!["claude-opus-4-1".to_owned()],
                needs_key: true,
                has_key: true,
                ..Default::default()
            },
            aiden_provider_prefs::types::Provider {
                id: "deepseek".to_owned(),
                kind: "openai".to_owned(),
                label: "DeepSeek".to_owned(),
                models: vec!["deepseek-chat".to_owned()],
                needs_key: true,
                has_key: false,
                ..Default::default()
            },
            aiden_provider_prefs::types::Provider {
                id: "custom:studio-box".to_owned(),
                kind: "openai".to_owned(),
                label: "Studio Box".to_owned(),
                models: vec!["box-model".to_owned()],
                needs_key: false,
                has_key: false,
                artwork: Some(json!({ "mimeType": "image/png", "dataBase64": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==" })),
                ..Default::default()
            },
        ];
    });
    app.pump();

    app.press("mod+k");
    app.click_role("option", "Change model");
    app.wait_until("Search models", |a| a.role("combobox", "Search models").is_some());
    assert!(app.h.by_key("palette-icon-model:zai::glm-5.3-zai").is_some());
    assert!(app.h.by_key("palette-icon-model:anthropic::claude-opus-4-1-claude").is_some());
    assert!(app.h.by_key("palette-icon-model:custom:studio-box::box-model-custom").is_some());
    assert!(app.h.by_key("palette-icon-provider-setup:deepseek-deepseek").is_some());

    // Escape steps back to root, then Manage providers shows provider logos.
    app.press("Escape");
    app.click_role("option", "Manage providers");
    app.wait_until("Search providers", |a| a.role("combobox", "Search providers").is_some());
    assert!(app.h.by_key("palette-icon-provider:zai-zai").is_some());
    assert!(app.h.by_key("palette-icon-provider:custom:studio-box-custom").is_some());
}

/// ts: command palette preserves selected chat on live ${field} change
#[test]
fn command_palette_preserves_selected_chat_on_live_field_change() {
    for field in ["title", "timestamp"] {
        let mut app = launched();
        seed_palette_chats(&mut app);
        app.press("mod+k");
        app.click_role("option", "Search chats");
        app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "Repeated palette title");
        assert_eq!(palette_options(&app).len(), 2);
        app.press("ArrowDown");
        assert_eq!(
            app.state().command_palette.as_ref().unwrap().selected_id.as_deref(),
            Some("chat:palette-chat-second")
        );
        app.h.update(move |s, _| {
            if let Some(c) = s.sidebar.chats.iter_mut().find(|c| c.id == "palette-chat-second") {
                if field == "title" {
                    c.title = "Repeated palette title renamed".to_owned();
                } else {
                    c.last_activity_at = 2_051_265_600_000.0; // 2035-01-01
                }
            }
        });
        app.pump();
        assert_eq!(
            app.state().command_palette.as_ref().unwrap().selected_id.as_deref(),
            Some("chat:palette-chat-second"),
            "live {field} change preserved selected chat"
        );
        if field == "title" {
            assert!(app.has_text_containing("renamed"));
        } else {
            assert!(app.has_text_containing("2035"));
        }
        app.press("Enter");
        app.wait_until("palette closed", |a| a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());
        assert_eq!(app.state().open_chat_id(), Some("palette-chat-second"));
    }
}

/// ts: command palette direct ${mode.label} entry discards stale root selection
#[test]
fn command_palette_direct_mode_entry_discards_stale_root_selection() {
    let cases = [
        (aiden_keymap::CommandId::ChatSearch, "chats"),
        (aiden_keymap::CommandId::ModelChange, "models"),
        (aiden_keymap::CommandId::ProviderManage, "providers"),
        (aiden_keymap::CommandId::SettingsSearch, "settings"),
    ];
    for (cmd, label) in cases {
        let mut app = launched();
        app.press("mod+k");
        app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "Toggle sidebar");
        app.press("Escape");
        app.wait_until("palette closed", |a| a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());
        app.h.update(move |s, tx| {
            assert!(aiden_desktop::commands::run(s, cmd, tx));
        });
        app.pump();
        let expected_box = format!("Search {label}");
        assert!(app.role("combobox", &expected_box).is_some(), "direct entry opened {expected_box}");
        assert_eq!(app.state().command_palette.as_ref().unwrap().query.text, "");
        // Exactly one row shows as selected, and it is enabled.
        assert_eq!(selected_option_count(&app), 1, "one selected row for {label}");
        let selected = palette_options(&app)
            .into_iter()
            .find(|n| app.has_state("option", n.name().unwrap_or(""), "selected"))
            .and_then(|n| n.name().map(str::to_owned))
            .unwrap_or_default();
        assert!(!app.is_disabled("option", &selected), "the selected row is enabled");
        app.press("Enter");
        if label == "providers" {
            // `getByText(..).toBeVisible()`: Radix hides the toaster from the accessibility tree
            // behind the modal palette (`hideOthers`), but the toast is on screen.
            app.wait_until("the refresh toast", |a| toast_shown(a, "Provider model catalogs refreshed"));
        } else {
            app.wait_until("palette closed after Enter", |a| {
                a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none()
            });
        }
    }
}

/// ts: command palette clears hidden and disabled selection and reselects across back navigation
#[test]
fn command_palette_clears_hidden_and_disabled_selection_and_reselects_across_back_navigation() {
    let mut app = launched();
    app.press("mod+k");
    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "Toggle sidebar");
    assert!(!palette_options(&app).is_empty());

    // Non-matching query clears selection; Enter keeps palette open.
    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "zzq-no-such-command");
    assert_eq!(palette_options(&app).len(), 0);
    app.press("Enter");
    assert!(app.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_some());

    // Disabled command cannot be selected or activated by Enter.
    app.h.update(|s, _| {
        s.external_editors.editors.clear();
        s.external_editors.discovered = true;
    });
    app.pump();
    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "Open workspace in preferred editor");
    let state = app.state().command_palette.as_ref().unwrap();
    let (items, _) = aiden_desktop::command_palette::items_for(app.state(), state);
    assert!(aiden_desktop::command_palette::resolved_selected_id(&items, state.selected_id.as_deref()).is_none());
    app.press("Enter");
    assert!(app.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_some());

    // Enter Search chats -> Escape back -> reselects Search chats -> Enter -> Enter activates New chat.
    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "Search chats");
    app.press("Enter");
    assert!(app.role("combobox", "Search chats").is_some());
    app.press("Escape");
    assert!(app.role("combobox", "Search commands").is_some());
    assert_eq!(app.state().command_palette.as_ref().unwrap().selected_id.as_deref(), Some("mode:chats"));
    app.press("Enter");
    assert!(app.role("combobox", "Search chats").is_some());
    app.press("Enter");
    app.wait_until("palette closed", |a| a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());
}

/// ts: command palette loads model results when settings resolve after providers
#[test]
fn command_palette_loads_model_results_when_settings_resolve_after_providers() {
    let mut app = launched();
    app.h.update(|s, _| {
        s.settings = None;
        s.providers.list = ["first", "second"]
            .into_iter()
            .map(|id| aiden_provider_prefs::types::Provider {
                id: format!("late-settings-{id}"),
                kind: "openai".to_owned(),
                label: "Delayed settings provider".to_owned(),
                models: vec!["readiness-model".to_owned()],
                needs_key: false,
                has_key: false,
                ..Default::default()
            })
            .collect();
    });
    app.pump();
    app.press("mod+k");
    app.click_role("option", "Change model");
    app.wait_until("Search models", |a| a.role("combobox", "Search models").is_some());
    // Hidden models come from settings: until they resolve, no model rows and no loading row.
    assert!(!app.has_text("Loading models…"));
    assert_eq!(palette_options(&app).len(), 0);
    app.h.update(|s, _| {
        s.reload_settings();
        s.sync();
    });
    app.pump();
    app.wait_until("both model rows", |a| palette_options(a).len() == 2);
    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "Delayed settings provider");
    assert_eq!(palette_options(&app).len(), 2);
    assert_eq!(selected_option_count(&app), 1);
    app.press("Enter");
    app.wait_until("palette closed", |a| a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());
}

/// ts: command palette prefers matching provider actions over forced retries
#[test]
fn command_palette_prefers_matching_provider_actions_over_forced_retries() {
    let mut app = launched();
    // `providers:list` throws and `providers:refresh` waits on a gate, then the page reloads.
    app.h.update(|s, _| {
        s.palette_faults.providers_list_fails = true;
        s.palette_faults.hold_refresh_providers = true;
        s.reload_providers();
        s.sync();
    });
    app.h.update(|s, tx| {
        aiden_desktop::commands::run(s, aiden_keymap::CommandId::ProviderManage, tx);
    });
    app.pump();
    assert!(app.role("combobox", "Search providers").is_some());

    let retry_name = "Providers could not be loaded Retry";
    assert!(app.role("option", retry_name).is_some(), "retry row must be visible");
    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "Retry");
    assert!(app.has_state("option", retry_name, "selected"));

    // Typing "Refresh" prefers the matching ordinary action over the forceMount retry;
    // pressing Enter immediately invokes Refresh without needing arrows.
    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "Refresh");
    assert!(app.has_state("option", "Refresh provider catalogs", "selected"));
    app.press("Enter");
    assert_eq!(app.state().palette_faults.providers_refresh_calls, 1);

    // While Refresh is busy it becomes disabled, so the forceMount retry becomes the fallback.
    assert!(app.is_disabled("option", "Refreshing providers…"));
    assert!(app.has_state("option", retry_name, "selected"));

    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "🧪 no matching palette result");
    assert!(app.has_state("option", retry_name, "selected"));
    let calls_before = app.state().palette_faults.providers_list_calls;
    app.press("Enter");
    assert!(app.state().palette_faults.providers_list_calls > calls_before);

    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "");
    assert!(app.has_state("option", retry_name, "selected"));
    app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "Refresh");
    assert!(app.has_state("option", retry_name, "selected"));

    // Release the held refresh: Refresh becomes enabled again with the query unchanged, and
    // selection reconciliation automatically moves off the retry fallback onto Refresh.
    app.h.update(|s, _| aiden_desktop::command_palette::finish_held_provider_refresh(s));
    app.pump();
    assert!(!app.is_disabled("option", "Refresh provider catalogs"));
    assert!(app.has_state("option", "Refresh provider catalogs", "selected"));
    assert!(!app.has_state("option", retry_name, "selected"));
    app.press("Enter");
    assert_eq!(app.state().palette_faults.providers_refresh_calls, 2);
}

/// ts: command palette ${mode.label} retry fallback follows errors and recovery
#[test]
fn command_palette_retry_fallback_follows_errors_and_recovery() {
    for (command, label, retry_title, ordinary) in [
        (aiden_keymap::CommandId::ChatSearch, "chats", "Chats could not be loaded Retry", "New chat"),
        (aiden_keymap::CommandId::ModelChange, "models", "Models could not be loaded Retry", "Aiden E2E Vision"),
    ] {
        let mut app = launched();
        if label == "chats" {
            // `chats:list` waits on a gate and then throws: the list is still loading.
            app.h.update(|s, _| {
                s.palette_faults.chats_list_fails = true;
                s.sidebar.load = aiden_shell::host::LoadState::Loading;
                s.sync();
            });
        } else {
            // Provider loading reaches its error first (it gates the shell in TS too).
            app.h.update(|s, _| {
                s.palette_faults.providers_list_fails = true;
                s.reload_providers();
                s.sync();
            });
        }
        app.h.update(move |s, tx| {
            aiden_desktop::commands::run(s, command, tx);
        });
        app.pump();
        assert!(app.role("combobox", &format!("Search {label}")).is_some());

        app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "🧪 no matching palette result");
        if label == "chats" {
            assert!(app.is_disabled("option", "Loading chats…"));
            assert_eq!(selected_option_count(&app), 0);
            app.press("Enter");
            assert!(app.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_some());
            // Release the gate: the pending read settles with its error.
            app.h.update(|s, _| {
                s.reload_chats();
                s.sync();
            });
            app.pump();
        }
        assert!(app.has_state("option", retry_title, "selected"), "{label}: retry must be selected");

        app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, ordinary);
        if label == "chats" {
            assert!(app.has_state("option", "New chat", "selected"));
            assert!(!app.has_state("option", retry_title, "selected"));
        } else {
            // Model errors replace ordinary results; retry is the only enabled row.
            assert!(app.has_state("option", retry_title, "selected"));
        }

        app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, "🧪 no matching palette result");
        assert!(app.has_state("option", retry_title, "selected"));

        // Mark recovered, press Enter to retry -> retry row disappears, 0 options, 0 selected.
        app.h.update(move |s, _| {
            if label == "chats" {
                s.palette_faults.chats_list_fails = false;
            } else {
                s.palette_faults.providers_list_fails = false;
            }
        });
        let calls_before = if label == "chats" {
            app.state().palette_faults.chats_list_calls
        } else {
            app.state().palette_faults.providers_list_calls
        };
        app.press("Enter");
        let calls_after = if label == "chats" {
            app.state().palette_faults.chats_list_calls
        } else {
            app.state().palette_faults.providers_list_calls
        };
        assert_eq!(calls_after, calls_before + 1, "{label}: Enter must invoke retry");
        assert!(app.role("option", retry_title).is_none());
        assert_eq!(palette_options(&app).len(), 0);
        assert_eq!(selected_option_count(&app), 0);

        app.fill(aiden_desktop::command_palette::PALETTE_INPUT_KEY, ordinary);
        assert_eq!(selected_option_count(&app), 1);
        app.press("Enter");
        app.wait_until("palette closed", |a| a.h.by_key(aiden_desktop::command_palette::PALETTE_CONTENT_KEY).is_none());
    }
}

/// LM Studio with `count` discovered chat models, onboarded.
fn launched_with_models(count: usize) -> AppHarness {
    let catalog = (0..count).map(|i| format!("Aiden E2E Model {i:02}")).collect();
    let opts = Options { catalog: Some(catalog), ..Options::default().with_workspace("Aiden E2E workspace") };
    let mut app = AppHarness::launch(opts);
    app.finish_lm_studio_onboarding();
    app
}

/// The selected provider's model ids, in list order.
fn lm_studio_models(app: &AppHarness) -> (String, Vec<String>) {
    let state = app.state();
    let provider = state.providers.selection.provider_id.clone();
    let models = state.providers.list.iter().find(|p| p.id == provider).map(|p| p.models.clone()).unwrap_or_default();
    (provider, models)
}

fn value(provider: &str, model: &str) -> String {
    aiden_provider_prefs::model_picker_data::encode_selection(provider, model)
}

/// The Other models list's row for `model`.
fn picker_row_key(provider: &str, model: &str) -> String {
    aiden_feature_models::list::row_key(aiden_feature_models::popover::LIST_KEY, &value(provider, model))
}

/// The row lies wholly inside the list's scroll viewport.
fn row_in_list_view(app: &AppHarness, row_key: &str) -> bool {
    let list_key = format!("{}-list", aiden_feature_models::popover::LIST_KEY);
    let (Some(list), Some(row)) = (app.h.by_key(&list_key), app.h.by_key(row_key)) else { return false };
    let ([_, list_y, _, list_h], [_, row_y, _, row_h]) = (list.info.rect, row.info.rect);
    row_y >= list_y - 0.5 && row_y + row_h <= list_y + list_h + 0.5
}

fn open_other_models(app: &mut AppHarness) {
    app.click_key(aiden_feature_models::popover::TRIGGER_KEY);
    app.wait_until("model popover opens", |a| a.h.by_key(aiden_feature_models::popover::OTHER_MODELS_KEY).is_some());
    // ⌘L, so the pointer stays on the trigger rather than over the rows the list draws.
    app.press("mod+l");
    app.wait_until("Other models list shows", |a| a.role("heading", "Other models").is_some());
}

/// Picks `model` for new chats and opens Other models on it.
fn open_other_models_on(app: &mut AppHarness, provider: &str, model: &str) {
    let (provider, model) = (provider.to_owned(), model.to_owned());
    app.h.update(move |s, _| aiden_feature_models::ModelsHost::choose_model(s, &provider, &model));
    app.pump();
    open_other_models(app);
}

/// cmdk scrolls its selected row into view when the list mounts: Other models opens on the
/// current model highlighted and visible even when it sits below the first rows.
#[test]
fn other_models_opens_scrolled_to_the_current_model() {
    let mut app = launched_with_models(30);
    let (provider, models) = lm_studio_models(&app);
    assert!(models.len() >= 30, "the catalog lists every model: {models:?}");
    let last = models.last().cloned().expect("a model");
    open_other_models_on(&mut app, &provider, &last);
    let key = picker_row_key(&provider, &last);
    app.wait_until("the current model's row is scrolled into the list", |a| row_in_list_view(a, &key));
    assert_eq!(
        app.state().models_ui.popover.list.preview,
        Some(value(&provider, &last)),
        "the current model is the highlighted row"
    );
    assert!(
        !row_in_list_view(&app, &picker_row_key(&provider, &models[0])),
        "the list scrolled away from its top to reveal the current model"
    );
}

/// cmdk selects the first match when the filter changes and scrolls it into view.
#[test]
fn filtering_other_models_reveals_the_first_match() {
    let mut app = launched_with_models(30);
    let (provider, models) = lm_studio_models(&app);
    let last = models.last().cloned().expect("a model");
    open_other_models_on(&mut app, &provider, &last);
    let last_key = picker_row_key(&provider, &last);
    app.wait_until("scrolled to the current model", |a| row_in_list_view(a, &last_key));
    let target = models[1].clone();
    app.type_text(&target);
    let key = picker_row_key(&provider, &target);
    app.wait_until("the first match is scrolled into view", |a| row_in_list_view(a, &key));
    assert_eq!(
        app.state().models_ui.popover.list.preview,
        Some(value(&provider, &target)),
        "the first match is highlighted"
    );
}

/// `visibleModelEntries`: a model hidden in Settings leaves the Other models list.
#[test]
fn models_hidden_in_settings_leave_the_other_models_list() {
    let mut app = launched_with_models(3);
    let (provider, models) = lm_studio_models(&app);
    let (shown, hidden) = (models[0].clone(), models[1].clone());
    // A profile the Electron app wrote with a model hidden in Settings → Providers.
    let hidden_map = json!({ provider.clone(): [hidden.clone()] });
    app.h.update(move |s, _| {
        s.services
            .stores
            .settings
            .mutate(|document| {
                if let Some(settings) =
                    document.as_object_mut().and_then(|root| root.get_mut("settings")).and_then(Value::as_object_mut)
                {
                    settings.insert("hiddenModelsByProvider", hidden_map.clone());
                }
                Ok(())
            })
            .expect("hide a model");
        s.reload_settings();
    });
    app.pump();
    open_other_models(&mut app);
    assert!(app.h.by_key(&picker_row_key(&provider, &shown)).is_some(), "a visible model is listed");
    assert!(app.h.by_key(&picker_row_key(&provider, &hidden)).is_none(), "the hidden model is not listed");
}

/// Gives `model` its own effort levels (Settings → Providers → model options: GLM / vLLM).
fn make_reasoning_model(app: &mut AppHarness, provider: &str, model: &str) {
    let (p, m) = (provider.to_owned(), model.to_owned());
    app.h.update(move |s, _| {
        let current = s.providers.list.iter().find(|x| x.id == p).cloned().expect("LM Studio");
        let mut record = aiden_json::to_value(&current).expect("provider json");
        let options = json!({ "reasoning": true, "effortControl": "glm" });
        let entry = record
            .as_object_mut()
            .and_then(|o| o.get_mut("modelMetadata"))
            .and_then(Value::as_object_mut)
            .and_then(|by_model| by_model.get_mut(&m))
            .and_then(Value::as_object_mut)
            .expect("discovered model metadata");
        entry.insert("overrides", options);
        let next: aiden_provider_prefs::types::Provider = aiden_json::from_value(record).expect("provider");
        aiden_desktop::providers::save_provider(&s.services.stores, &next).expect("save provider");
        s.reload_providers();
    });
}

/// `agentSliderStopSetsEffort`: on a stop that sets its own effort the stop is the control, so
/// the composer's effort control hides; a pick from the list (Custom) shows it again.
#[test]
fn a_slider_stop_with_its_own_effort_hides_the_effort_control() {
    let mut app = launched_with_models(2);
    let (provider, models) = lm_studio_models(&app);
    let model = models[0].clone();
    make_reasoning_model(&mut app, &provider, &model);
    let (p, m) = (provider.clone(), model.clone());
    app.h.update(move |s, _| aiden_feature_models::ModelsHost::choose_model(s, &p, &m));
    app.pump();
    app.wait_until("the effort control shows for a reasoning model", |a| a.h.by_key("composer-thinking").is_some());
    let (p, m) = (provider.clone(), model.clone());
    app.h.update(move |s, _| {
        use aiden_provider_prefs::agent_slider_view::{AgentSliderSettings, AgentSliderStop};
        let stop = |id: &str, label: &str, level: Option<&str>| AgentSliderStop {
            id: id.to_owned(),
            label: label.to_owned(),
            provider_id: Some(p.clone()),
            model: Some(m.clone()),
            thinking_level: level.map(str::to_owned),
        };
        let slider = AgentSliderSettings {
            stops: vec![
                stop("stop_fast", "Fast", Some("low")),
                stop("stop_high", "Deep", Some("high")),
                stop("stop_max", "Max", Some("max")),
            ],
            home_stop_id: "stop_high".to_owned(),
        };
        aiden_feature_models::ModelsHost::save_agent_slider(s, slider).expect("save slider");
        aiden_feature_models::ModelsHost::choose_stop(s, &p, &m, Some("high"));
    });
    app.pump();
    app.wait_until("on the stop, the effort control hides", |a| a.h.by_key("composer-thinking").is_none());
    app.h.update(move |s, _| aiden_feature_models::ModelsHost::choose_model(s, &provider, &model));
    app.pump();
    app.wait_until("Custom shows the effort control again", |a| a.h.by_key("composer-thinking").is_some());
}

/// `hostNewChatPatch`: a new-chat pick without a level clears the saved `lastThinkingLevel`.
#[test]
fn a_new_chat_pick_without_a_level_clears_the_saved_level() {
    let mut app = launched_with_models(2);
    let (provider, models) = lm_studio_models(&app);
    let model = models[0].clone();
    let saved = |app: &AppHarness| {
        app.state().services.settings.get_raw().ok().and_then(|v| v.get("lastThinkingLevel").cloned())
    };
    let (p, m) = (provider.clone(), model.clone());
    app.h.update(move |s, _| aiden_feature_models::ModelsHost::choose_stop(s, &p, &m, Some("high")));
    assert_eq!(saved(&app), Some(json!("high")));
    app.h.update(move |s, _| aiden_feature_models::ModelsHost::choose_stop(s, &provider, &model, None));
    assert_eq!(saved(&app), None, "the same model without a level clears the saved level");
}

/// chat-pane.tsx `changeProviderThinking`: in a chat that owns its model, the thinking control
/// saves the level for that model (`providerThinkingByModel`) and clears the chat's own level
/// (`clearOwnThinkingLevel`, `select(provider, model, null)` on the chat), so the chat runs at the
/// model's level; the app's new-chat level is left alone.
#[test]
fn a_thinking_change_in_a_chat_changes_only_that_chat() {
    let mut app = launched_with_models(2);
    let (provider, models) = lm_studio_models(&app);
    let model = models[0].clone();
    make_reasoning_model(&mut app, &provider, &model);
    let (p, m) = (provider.clone(), model.clone());
    app.h.update(move |s, _| aiden_feature_models::ModelsHost::choose_stop(s, &p, &m, Some("low")));
    app.pump();
    let workspace = active_workspace_id(&app);
    let chat_id = seed_chats(&mut app, &workspace, &[("chat-thinking", "Thinking chat", "Hello")]).remove(0);
    app.state()
        .services
        .chats
        .set_chat_model_selection(&chat_id, &provider, &model, None, Some(Some("low")))
        .expect("the chat runs on the reasoning model");
    let id = chat_id.clone();
    app.h.update(move |s, _| s.navigate(aiden_shell_core::route::Route::Chat { chat_id: id }));
    app.pump();
    app.wait_until("the chat's effort control shows", |a| a.has_state("radio", "Thinking: low effort", "checked"));

    let high = aiden_feature_models::thinking::radio_key("composer-thinking", "high");
    app.h.hover("composer-thinking");
    app.h.focus(&high);
    app.h.advance(500.0);
    app.pump();
    app.click_key(&high);
    app.wait_until("the chat shows its new level", |a| a.has_state("radio", "Thinking: high effort", "checked"));

    let chat = app.state().services.chats.get(&chat_id).expect("read chat").expect("chat");
    assert!(
        chat.get("thinkingLevel").is_none_or(|v| v.is_null()),
        "the chat's own level clears: {:?}",
        chat.get("thinkingLevel")
    );
    let by_model = app.state().services.settings.get_raw().ok().and_then(|v| v.get("providerThinkingByModel").cloned());
    assert_eq!(by_model, Some(json!({ provider.clone(): { model.clone(): "high" } })), "the level is the model's");
    assert_eq!(app.state().effective_thinking_level(None).as_deref(), Some("high"), "the chat's turns run at it");
    let saved = app.state().services.settings.get_raw().ok().and_then(|v| v.get("lastThinkingLevel").cloned());
    assert_eq!(saved, Some(json!("low")), "the new-chat level is unchanged");
    assert_eq!(app.state().providers.selection.thinking_level.as_deref(), Some("low"), "new chats still start on low");
}

/// chat-pane.tsx: the composer shows `ownLevelIn(levels) ?? <family>ThinkingLevel`, the level
/// saved for the model. A new chat on that model, without a level of its own, restores it, and
/// its turn asks for it (`turnThinkingLevel`).
#[test]
fn a_new_chat_on_a_model_restores_the_level_saved_for_it() {
    let mut app = launched_with_models(2);
    let (provider, models) = lm_studio_models(&app);
    let (model, other) = (models[0].clone(), models[1].clone());
    make_reasoning_model(&mut app, &provider, &model);
    let (p, m) = (provider.clone(), model.clone());
    app.h.update(move |s, _| aiden_feature_models::ModelsHost::choose_stop(s, &p, &m, Some("low")));
    app.pump();
    app.wait_until("the effort control shows low", |a| a.has_state("radio", "Thinking: low effort", "checked"));

    // The radiogroup's arrow keys (thinking-control.tsx `onKeyDown`): Low → High.
    app.h.focus(&aiden_feature_models::thinking::radio_key("composer-thinking", "low"));
    app.pump();
    app.press("ArrowDown");
    app.pump();
    app.wait_until("the control shows high", |a| a.has_state("radio", "Thinking: high effort", "checked"));
    assert_eq!(app.state().providers.selection.thinking_level, None, "the new chat's own level cleared");
    let saved = app.state().services.settings.get_raw().ok().and_then(|v| v.get("lastThinkingLevel").cloned());
    assert!(saved.as_ref().is_none_or(|v| v.is_null()), "the new-chat default carries no level of its own: {saved:?}");

    // Away to another model and back from the list (a list pick sends no level).
    let (p, o) = (provider.clone(), other.clone());
    app.h.update(move |s, _| aiden_feature_models::ModelsHost::choose_model(s, &p, &o));
    app.pump();
    let (p, m) = (provider.clone(), model.clone());
    app.h.update(move |s, _| aiden_feature_models::ModelsHost::choose_model(s, &p, &m));
    app.pump();
    app.wait_until("the model's saved level is back", |a| a.has_state("radio", "Thinking: high effort", "checked"));
    assert_eq!(app.state().effective_thinking_level(None).as_deref(), Some("high"), "the new chat's turn asks for it");
}

/// chat-pane.tsx `thinkingControl`: a local model without effort levels, and a local slider stop
/// that sets its own effort, show the reasoning switch in the effort control's place; flipping it
/// saves `showLocalModelReasoning` and keeps the selection's own level.
#[test]
fn a_local_model_without_effort_levels_offers_the_reasoning_switch() {
    let mut app = launched_with_models(2);
    let (provider, models) = lm_studio_models(&app);
    let model = models[0].clone();
    let (p, m) = (provider.clone(), model.clone());
    app.h.update(move |s, _| aiden_feature_models::ModelsHost::choose_model(s, &p, &m));
    app.pump();
    app.wait_until("the switch shows for a local model", |a| {
        a.has_state("switch", "Hide local model reasoning", "checked")
    });
    assert!(app.h.by_key("composer-thinking").is_none(), "no effort levels to offer");

    app.click_role("switch", "Hide local model reasoning");
    app.wait_until("the switch turns off", |a| a.role("switch", "Show local model reasoning").is_some());
    let saved = app.state().services.settings.get_raw().ok().and_then(|v| v.get("showLocalModelReasoning").cloned());
    assert_eq!(saved, Some(json!(false)));

    // A stop with its own effort on a local reasoning model: the stop is the control, the switch
    // stays.
    make_reasoning_model(&mut app, &provider, &model);
    let (p, m) = (provider.clone(), model.clone());
    app.h.update(move |s, _| {
        use aiden_provider_prefs::agent_slider_view::{AgentSliderSettings, AgentSliderStop};
        let stop = |id: &str, label: &str, level: &str| AgentSliderStop {
            id: id.to_owned(),
            label: label.to_owned(),
            provider_id: Some(p.clone()),
            model: Some(m.clone()),
            thinking_level: Some(level.to_owned()),
        };
        let slider = AgentSliderSettings {
            stops: vec![
                stop("stop_fast", "Fast", "low"),
                stop("stop_high", "Deep", "high"),
                stop("stop_max", "Max", "max"),
            ],
            home_stop_id: "stop_high".to_owned(),
        };
        aiden_feature_models::ModelsHost::save_agent_slider(s, slider).expect("save slider");
        aiden_feature_models::ModelsHost::choose_stop(s, &p, &m, Some("high"));
    });
    app.pump();
    app.wait_until("the stop hides the effort control", |a| a.h.by_key("composer-thinking").is_none());
    assert!(app.role("switch", "Show local model reasoning").is_some(), "the local switch stays on a stop");
    app.click_role("switch", "Show local model reasoning");
    app.wait_until("the switch turns on", |a| a.role("switch", "Hide local model reasoning").is_some());
    assert_eq!(app.state().providers.selection.thinking_level.as_deref(), Some("high"), "the stop keeps its effort");
}

/// ts: compaction commands keep cancellation available for every engine
#[test]
fn compaction_commands_keep_cancellation_available_for_every_engine() {
    use aiden_generation_core::compaction::CompactionEngine;
    let mut app = launched();
    app.send("Create a chat for compaction command testing.");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let chat = app.state().open_chat_id().expect("the open chat").to_owned();
    let before = app.state().transcript.messages.len();
    // Even the instant local engine waits for Cancel, as the TS case holds its IPC open.
    app.h.update(|s, _| s.turns.test_seams.hold_compactions = true);

    for (command, engine, status) in [
        ("/compact", None, "Compacting chat…"),
        ("/compact-LLM", Some(CompactionEngine::Llm), "Compacting with LLM…"),
        ("/compact-VCC", Some(CompactionEngine::Vcc), "Compacting with pi-vcc…"),
    ] {
        app.fill(COMPOSER_INPUT_KEY, command);
        app.wait_until("the slash palette", |a| a.role("listbox", "Slash commands").is_some());
        app.press("Enter");
        app.wait_until("the compaction status", |a| {
            a.all("status").iter().any(|n| n.name().is_some_and(|text| text.starts_with(status)))
        });
        assert_eq!(app.state().turns.compaction_runs.get(&chat).map(|run| run.engine), Some(engine), "{command}");
        assert!(app.button("Cancel").is_some(), "{command} can be cancelled");
        // Typing stays open during compaction; submissions queue behind it.
        app.fill(COMPOSER_INPUT_KEY, "still typing");
        assert_eq!(app.state().composer.edit.text, "still typing");
        app.fill(COMPOSER_INPUT_KEY, "");
        app.click_button("Cancel");
        app.wait_until("the cancelled compaction to end", |a| {
            a.button("Cancel").is_none() && !a.state().turns.manual_compacting.contains_key(&chat)
        });
        app.fill(COMPOSER_INPUT_KEY, "typed after");
        assert_eq!(app.state().composer.edit.text, "typed after");
    }
    assert_eq!(app.state().transcript.messages.len(), before, "a cancelled compaction left nothing behind");

    // Another session command must not inherit compaction's cancellation affordance.
    app.fill(COMPOSER_INPUT_KEY, "/export");
    app.wait_until("the slash palette", |a| a.role("listbox", "Slash commands").is_some());
    app.press("Enter");
    app.wait_until("the export status", |a| a.role("status", "Exporting chat…").is_some());
    assert!(app.button("Cancel").is_none());
    app.answer_file_dialog(None);
    app.wait_until("the export to end", |a| a.role("status", "Exporting chat…").is_none());
}

/// ts: Find in chat brings each match into view, even far apart in one tall code block
#[test]
fn find_in_chat_brings_each_match_into_view_even_far_apart_in_one_tall_code_block() {
    use aiden_feature_transcript::chat_find_bar::{CHAT_FIND_INPUT_KEY, CHAT_FIND_STATUS_KEY, match_highlight_key};
    let mut app = launched();
    let workspace = active_workspace_id(&app);
    let ids = seed_chats(&mut app, &workspace, &[("find-tall-block", "Tall code block", "Show the log")]);
    let mut lines: Vec<String> = (1..=150).map(|line| format!("line {line}")).collect();
    lines[1] = "needle near the top".to_owned();
    lines[148] = "needle near the bottom".to_owned();
    let content = format!("Here it is:\n\n```\n{}\n```", lines.join("\n"));
    app.state()
        .services
        .chats
        .append_message(&ids[0], &json!({ "role": "assistant", "content": content.as_str() }), AppendMeta::default())
        .expect("append the tall reply");
    app.press("mod+1");
    app.wait_until("the tall reply", |a| a.has_text_containing("Here it is:"));

    // The painted current match sits inside the visible conversation.
    let visible = |app: &AppHarness, index: usize| {
        let key = match_highlight_key(index);
        let Some([_, y, _, h]) = app.h.by_key(&key).map(|n| n.info.rect) else { return false };
        let [_, top, _, height] =
            app.h.by_key(aiden_feature_transcript::list::SCROLL_KEY).expect("the conversation").info.rect;
        h > 0.0 && y >= top && y + h <= top + height
    };
    let status = |app: &AppHarness| {
        app.h
            .by_key(CHAT_FIND_STATUS_KEY)
            .and_then(|n| n.info.text.clone().or(n.info.label.clone()))
            .unwrap_or_default()
    };
    app.h.focus(COMPOSER_INPUT_KEY);
    app.press("mod+f");
    app.wait_until("the find bar", |a| a.h.focused().is_some_and(|k| k.ends_with(CHAT_FIND_INPUT_KEY)));
    app.type_text("needle");
    app.wait_until("the first match in view", |a| status(a) == "1 of 2" && visible(a, 0));
    assert!(!visible(&app, 1), "the block is too tall to show both matches");
    app.press("Enter");
    app.wait_until("the second match in view", |a| status(a) == "2 of 2" && visible(a, 1));
    app.press("shift+Enter");
    app.wait_until("the first match in view again", |a| status(a) == "1 of 2" && visible(a, 0));
}
