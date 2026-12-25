//! `rune::region_with` shell isolation and invalidation tests (W2-4).

use aiden_chats::{AppendMeta, NewChat};
use aiden_core::Platform;
use aiden_desktop::view::COMPOSER_INPUT_KEY;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::SettingsHost;
use aiden_json::{Value, json};
use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell::host::SidebarHost;
use aiden_shell::look::Look;
use aiden_shell::region_stamp::{sidebar_stamp, top_bar_stamp};
use aiden_shell::sidebar::{SEARCH_KEY, SHORTCUT_REVEAL_DELAY_MS, chat_key};
use aiden_shell_core::route::Route;

fn launched() -> AppHarness {
    let mut app = AppHarness::launch(
        // Remote Access goes on below: never on the real network, nor announced to it.
        Options::default().with_workspace("Aiden E2E workspace").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    app
}

fn seed_chats(app: &mut AppHarness, workspace_id: &str, entries: &[(&str, &str, &str)]) {
    std::fs::create_dir_all(app.paths().user_data.join("chats")).expect("create chats dir");
    for (id, title, content) in entries {
        let chat = app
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
        app.clock.advance(1_000);
    }
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.pump();
}

fn primary_mods() -> rune::Mods {
    if Platform::current() == Platform::MacOs {
        rune::Mods { cmd: true, logo: true, ..rune::Mods::default() }
    } else {
        rune::Mods { cmd: true, ctrl: true, ..rune::Mods::default() }
    }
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

#[test]
fn shell_regions_skip_rebuilds_on_typing_and_streaming_and_invalidate_on_mutations() {
    let mut app = launched();
    let ws = app.state().composer_snap.active_workspace_id.clone().expect("active workspace id");
    seed_chats(&mut app, &ws, &[("reg-alpha", "Alpha chat", "Alpha body"), ("reg-beta", "Beta chat", "Beta body")]);
    app.press("mod+1");
    app.wait_until("beta chat opened", |a| a.has_text("Beta body"));

    let current_stamps = |a: &AppHarness| -> (u64, u64) {
        let s = a.state();
        let ui = &s.shell;
        let look = Look::of(ui.appearance.as_ref(), ui.dark, ui.host, ui.translucent_sidebar, s.applied.reduce_motion);
        let inset = ui.collapsed_header_inset();
        (sidebar_stamp(s, &look), top_bar_stamp(s, inset, &look))
    };

    // 1. Composer keystrokes must NOT invalidate sidebar or chat top bar stamps.
    let (side_before, bar_before) = current_stamps(&app);
    for chunk in ["Hello ", "from ", "the composer!"] {
        app.h.focus(COMPOSER_INPUT_KEY);
        app.type_text(chunk);
        app.pump();
    }
    assert_eq!(app.state().composer.edit.text, "Hello from the composer!");
    let (side_after_typing, bar_after_typing) = current_stamps(&app);
    assert_eq!(side_before, side_after_typing, "composer typing must not invalidate sidebar region");
    assert_eq!(bar_before, bar_after_typing, "composer typing must not invalidate top-bar region");

    // 2. Streaming transcript token deltas must NOT invalidate sidebar or chat top bar stamps.
    for delta in ["Streaming ", "token ", "delta ", "one ", "two."] {
        app.h.update(|s, _| {
            s.transcript.streaming_text.get_or_insert_with(String::new).push_str(delta);
        });
        app.pump();
    }
    let (side_after_stream, bar_after_stream) = current_stamps(&app);
    assert_eq!(side_before, side_after_stream, "streaming tokens must not invalidate sidebar region");
    assert_eq!(bar_before, bar_after_stream, "streaming tokens must not invalidate top-bar region");
    app.h.update(|s, _| {
        s.transcript.streaming_text = None;
    });
    app.pump();

    // 3. Unread dot immediately invalidates sidebar and renders unread state.
    let before_unread = current_stamps(&app).0;
    app.h.update(|s, _| {
        if let Some(chat) = s.sidebar.chats.iter_mut().find(|c| c.id == "reg-alpha") {
            chat.unread = true;
        }
    });
    app.pump();
    let after_unread = current_stamps(&app).0;
    assert_ne!(before_unread, after_unread, "unread dot must invalidate sidebar region");
    assert!(
        app.h
            .by_key(&chat_key("reg-alpha"))
            .and_then(|n| n.name().map(str::to_owned))
            .is_some_and(|n| n.contains("Unread")),
        "unread dot must render on reg-alpha row"
    );

    // 4. Working spinner immediately invalidates sidebar and renders working state.
    let before_working = current_stamps(&app).0;
    app.h.update(|s, _| {
        if let Some(chat) = s.sidebar.chats.iter_mut().find(|c| c.id == "reg-alpha") {
            chat.unread = false;
            chat.state = ChatRowState::Working;
        }
    });
    app.pump();
    let after_working = current_stamps(&app).0;
    assert_ne!(before_working, after_working, "working spinner must invalidate sidebar region");
    assert!(
        app.h
            .by_key(&chat_key("reg-alpha"))
            .and_then(|n| n.name().map(str::to_owned))
            .is_some_and(|n| n.contains("Working")),
        "working status must render on reg-alpha row"
    );

    // 5. Rename immediately invalidates both sidebar and top bar and updates both surfaces.
    let (before_rename_side, before_rename_bar) = current_stamps(&app);
    app.h.update(|s, _| {
        SidebarHost::rename_chat(s, "reg-beta", "Beta Renamed").expect("rename reg-beta");
    });
    app.pump();
    let (after_rename_side, after_rename_bar) = current_stamps(&app);
    assert_ne!(before_rename_side, after_rename_side, "rename must invalidate sidebar region");
    assert_ne!(before_rename_bar, after_rename_bar, "rename must invalidate top-bar region");
    assert!(app.has_text("Beta Renamed"));

    // 6. Search filter immediately invalidates sidebar and filters rows.
    let before_filter = current_stamps(&app).0;
    app.fill(SEARCH_KEY, "Alpha");
    app.pump();
    let after_filter = current_stamps(&app).0;
    assert_ne!(before_filter, after_filter, "search filter must invalidate sidebar region");
    assert!(app.h.by_key(&chat_key("reg-alpha")).is_some());
    assert!(app.h.by_key(&chat_key("reg-beta")).is_none());
    app.fill(SEARCH_KEY, "");
    app.pump();

    // 7. Theme toggle immediately invalidates both sidebar and top bar.
    let (before_theme_side, before_theme_bar) = current_stamps(&app);
    app.h.update(|s, _| {
        let mut cfg = s.appearance.clone();
        cfg.mode = if s.applied.scheme == aiden_theme::Scheme::Dark {
            aiden_theme::AppearanceMode::Light
        } else {
            aiden_theme::AppearanceMode::Dark
        };
        SettingsHost::save_appearance(s, &cfg).expect("toggle theme mode");
    });
    app.pump();
    let (after_theme_side, after_theme_bar) = current_stamps(&app);
    assert_ne!(before_theme_side, after_theme_side, "theme toggle must invalidate sidebar region");
    assert_ne!(before_theme_bar, after_theme_bar, "theme toggle must invalidate top-bar region");

    // 8. Held modifier: arming Pending (< 400ms) is zero-dirty (stamp unchanged); crossing 400ms
    // reveals jump digits; Cmd-click multi-select suppresses jump digits (Picked) until release.
    let before_hold = current_stamps(&app).0;
    send_primary_modifier_hold(&mut app, true);
    app.advance_clock(SHORTCUT_REVEAL_DELAY_MS as u64 - 100);
    assert_eq!(before_hold, current_stamps(&app).0, "Pending modifier hold must keep sidebar stamp unchanged");
    assert!(shortcut_hints(&app).is_empty());

    app.advance_clock(150);
    assert_ne!(before_hold, current_stamps(&app).0, "Shown modifier hints must invalidate sidebar region");
    assert!(!shortcut_hints(&app).is_empty());

    // Simulate Cmd-click multi-select suppression -> Picked hides hints and stays suppressed while held.
    app.h.update(|s, _| {
        s.shell.mark_shortcut_reveal_picked();
        s.shell.selection.toggle("reg-alpha");
    });
    app.pump();
    assert!(shortcut_hints(&app).is_empty(), "Cmd-click multi-select must suppress jump digits");
    app.advance_clock(500);
    assert!(shortcut_hints(&app).is_empty(), "Picked phase must keep jump digits suppressed while held");
    send_primary_modifier_hold(&mut app, false);
    app.pump();

    // 9. Remote Access enabled (`remote_visible == true`, popover closed): advancing the clock
    // during composer typing and streaming must NOT invalidate the sidebar region.
    app.h.update(|s, _| {
        let runtime = &s.services.background.as_ref().expect("background runtime").runtime;
        s.services.remote.set_enabled(runtime, true).expect("enable Remote Access");
    });
    app.wait_until("Remote Access running", |a| {
        let st = a.state().services.remote.snapshot(None).status;
        st.enabled && st.running
    });
    // Move focus off `SEARCH_KEY` into the composer before capturing the baseline stamp.
    app.h.focus(COMPOSER_INPUT_KEY);
    app.pump();
    assert!(app.state().services.remote.snapshot(None).status.enabled);
    assert!(!app.state().peers.popover.open);
    let side_remote_before = current_stamps(&app).0;
    for chunk in ["remote ", "typing "] {
        app.h.focus(COMPOSER_INPUT_KEY);
        app.type_text(chunk);
        app.clock.advance(500);
        app.pump();
    }
    for delta in ["remote ", "stream "] {
        app.h.update(|s, _| {
            s.transcript.streaming_text.get_or_insert_with(String::new).push_str(delta);
        });
        app.clock.advance(500);
        app.pump();
    }
    assert_eq!(
        side_remote_before,
        current_stamps(&app).0,
        "typing/streaming with Remote Access enabled (popover closed) must not invalidate sidebar"
    );
    app.h.update(|s, _| {
        s.transcript.streaming_text = None;
    });
    app.pump();

    // 10. Inbox view: sub-minute clock ticks must NOT invalidate sidebar region during streaming.
    app.h.update(|s, _| {
        s.shell.view = aiden_shell_core::sidebar::SidebarView::Inbox;
    });
    app.pump();
    let side_inbox_before = current_stamps(&app).0;
    for delta in ["inbox ", "delta "] {
        app.h.update(|s, _| {
            s.transcript.streaming_text.get_or_insert_with(String::new).push_str(delta);
        });
        app.clock.advance(16);
        app.pump();
    }
    assert_eq!(
        side_inbox_before,
        current_stamps(&app).0,
        "sub-minute poll ticks in Inbox view must not invalidate sidebar region"
    );
    app.h.update(|s, _| {
        s.transcript.streaming_text = None;
        s.shell.view = aiden_shell_core::sidebar::SidebarView::Projects;
    });
    app.pump();

    // 11. Settings shell region stays warning-free across navigation and search.
    app.h.update(|s, _| s.navigate(Route::Settings { section: None }));
    app.pump();
    app.fill(aiden_feature_settings::shell::SEARCH_KEY, "Appearance");
    app.pump();
    app.fill(aiden_feature_settings::shell::SEARCH_KEY, "");
    app.pump();
    assert!(rune::memo::region_warnings().is_empty(), "expected zero stale-region warnings");
}
