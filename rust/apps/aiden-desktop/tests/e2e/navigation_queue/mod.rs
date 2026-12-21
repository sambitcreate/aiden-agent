//! Behavioral e2e tests for W2-3 held-key navigation coalescing, deferred route side effects,
//! worktree O(1) indexing, and startup command validation.

use std::path::Path;

use aiden_desktop::navigation_queue::{ChatNavQueue, PendingChatSideEffects};
use aiden_e2e::{AppHarness, E2E_WORKSPACE_ID, Options, START_MS};
use aiden_shell_core::route::Route;
use serde_json::{Value, json};

fn chat_next_event() -> rune::KeyEvent {
    #[cfg(target_os = "macos")]
    {
        rune::KeyEvent {
            key: rune::Key::Command(']'),
            mods: rune::Mods { shift: true, cmd: true, ..rune::Mods::default() },
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        rune::KeyEvent {
            key: rune::Key::Command(']'),
            mods: rune::Mods { shift: true, ctrl: true, ..rune::Mods::default() },
        }
    }
}

fn escape_event() -> rune::KeyEvent {
    rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() }
}

fn navigate_back_event() -> rune::KeyEvent {
    #[cfg(target_os = "macos")]
    {
        rune::KeyEvent { key: rune::Key::Command('['), mods: rune::Mods { cmd: true, ..rune::Mods::default() } }
    }
    #[cfg(not(target_os = "macos"))]
    {
        rune::KeyEvent { key: rune::Key::ArrowLeft, mods: rune::Mods { alt: true, ..rune::Mods::default() } }
    }
}

fn navigate_forward_event() -> rune::KeyEvent {
    #[cfg(target_os = "macos")]
    {
        rune::KeyEvent { key: rune::Key::Command(']'), mods: rune::Mods { cmd: true, ..rune::Mods::default() } }
    }
    #[cfg(not(target_os = "macos"))]
    {
        rune::KeyEvent { key: rune::Key::ArrowRight, mods: rune::Mods { alt: true, ..rune::Mods::default() } }
    }
}

fn write_private(path: &Path, value: &Value) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dir");
    }
    std::fs::write(path, format!("{}\n", serde_json::to_string(value).expect("encode json"))).expect("write json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod 0600");
    }
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn seed_profile(paths: &aiden_desktop::AppPaths, root: &Path, workspace_dir: &Path, count: usize, worktrees: usize) {
    let chats_dir = paths.user_data.join("chats");
    let index_path = chats_dir.join("index.json");
    let mut index = read_json(&index_path).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    for i in 0..count {
        let id = format!("nav-{i:02}");
        let updated_at = START_MS + 100_000 - i as i64 * 1_000;
        let created_at = updated_at - 1_000;
        let entry = json!({
            "id": id,
            "workspaceId": E2E_WORKSPACE_ID,
            "title": format!("Chat {i:02}"),
            "createdAt": created_at,
            "updatedAt": updated_at,
        });
        let mut file = entry.clone();
        file["messages"] = json!([
            {
                "id": format!("{id}-u0"),
                "role": "user",
                "content": format!("Prompt for {id}"),
                "timestamp": updated_at - 500,
            },
            {
                "id": format!("{id}-a0"),
                "role": "assistant",
                "content": format!("Reply body for {id}"),
                "timestamp": updated_at,
            }
        ]);
        write_private(&chats_dir.join(format!("{id}.json")), &file);
        index.push(entry);
    }
    write_private(&index_path, &Value::Array(index));

    if worktrees > 0 {
        let config_path = paths.user_data.join("config.json");
        let mut config = read_json(&config_path).expect("onboarded profile config.json");
        let repository = workspace_dir.to_string_lossy().into_owned();
        let workspaces = config["workspaces"].as_array_mut().expect("workspaces array");
        for i in 0..worktrees {
            let folder = root.join("worktrees").join(format!("wt-{i:03}"));
            std::fs::create_dir_all(&folder).expect("create worktree dir");
            let folder = folder.to_string_lossy().into_owned();
            workspaces.push(json!({
                "id": format!("wt-{i:03}"),
                "name": format!("Worktree {i:03}"),
                "folderPath": folder,
                "permission": "full",
                "createdAt": START_MS,
                "updatedAt": START_MS,
                "managedWorktree": {
                    "repositoryPath": repository,
                    "worktreePath": folder,
                    "branch": format!("aiden/wt-{i:03}"),
                    "createdFromHead": "0".repeat(40),
                },
            }));
        }
        write_private(&config_path, &config);
    }
}

fn seed_chats(count: usize, worktrees: usize) -> AppHarness {
    let mut options = Options::default().with_workspace("Nav workspace");
    options.chat_titles = false;
    let mut app = AppHarness::launch(options);
    app.finish_lm_studio_onboarding();
    let mut app = app.relaunch_with(|profile| {
        seed_profile(&profile.paths, profile.root(), &profile.workspace_dir, count, worktrees);
    });
    app.wait_until("seeded chats and worktrees", move |a| {
        let s = a.state();
        s.sidebar.chats.len() >= count && s.workspaces.iter().filter(|w| w.managed_worktree).count() == worktrees
    });

    // Reveal all seeded chats in the sidebar if more than the collapsed workspace preview limit.
    let limit = aiden_shell_core::sidebar::COLLAPSED_WORKSPACE_CHAT_LIMIT;
    if count > limit {
        let hidden = count - limit;
        app.click_button(&aiden_shell_core::sidebar::show_more_label(hidden));
    }
    // Open the first chat and settle any initial probes.
    app.h.update(|s, _| s.navigate(Route::Chat { chat_id: "nav-00".to_owned() }));
    app.h.update(|_, tx| tx.blur());
    app.pump();
    app.pump();
    app
}

#[test]
fn single_tap_chat_next_navigates_immediately_and_settles_deferred_side_effects_after_paint() {
    let mut app = seed_chats(12, 0);
    assert_eq!(app.state().open_chat_id(), Some("nav-00"));

    let opens_before = app.state().navigation.route_opens;
    let waves_before = app.state().navigation.side_effect_waves;

    app.h.rt.key(chat_next_event());
    app.pump();

    // Visible route + transcript + title switch happens synchronously on the first frame.
    assert_eq!(app.state().open_chat_id(), Some("nav-01"));
    assert_eq!(app.state().top.title, "Chat 01");
    assert_eq!(app.state().transcript.chat_id, "nav-01");
    assert_eq!(app.state().navigation.route_opens - opens_before, 1);
    assert!(
        matches!(
            &app.state().navigation.side_effects,
            PendingChatSideEffects::ArmedImmediate { chat_id, .. } if chat_id == "nav-01"
        ),
        "fresh tap should arm ArmedImmediate side effects, got {:?}",
        app.state().navigation.side_effects
    );

    // Next wake after first paint fires the single deferred side-effect wave.
    app.pump();
    assert_eq!(app.state().navigation.side_effects, PendingChatSideEffects::Idle);
    assert_eq!(app.state().navigation.side_effect_waves - waves_before, 1);
}

#[test]
fn ten_rapid_key_repeat_steps_execute_one_route_open_and_one_side_effect_wave() {
    let mut app = seed_chats(15, 0);
    assert_eq!(app.state().open_chat_id(), Some("nav-00"));

    let opens_before = app.state().navigation.route_opens;
    let waves_before = app.state().navigation.side_effect_waves;

    // Queue 10 rapid auto-repeats within a single frame batch before pumping.
    for _ in 0..10 {
        app.h.rt.repeat_key(chat_next_event());
    }
    app.pump();

    // All 10 virtual-cursor steps coalesce into 1 route open directly to nav-10.
    assert_eq!(app.state().open_chat_id(), Some("nav-10"));
    assert_eq!(app.state().top.title, "Chat 10");
    assert_eq!(app.state().transcript.chat_id, "nav-10");
    assert_eq!(app.state().navigation.route_opens - opens_before, 1, "10 repeats must open 1 route, not 10");
    assert_eq!(app.state().navigation.side_effect_waves - waves_before, 0, "side effects must wait for 100 ms settle");
    assert!(
        matches!(
            &app.state().navigation.side_effects,
            PendingChatSideEffects::Armed { chat_id, .. } if chat_id == "nav-10"
        ),
        "expected Armed(nav-10), got {:?}",
        app.state().navigation.side_effects
    );

    // Before 100 ms (3 pumps = 48 ms): still armed, 0 waves fired.
    for _ in 0..3 {
        app.pump();
    }
    assert_eq!(app.state().navigation.side_effect_waves - waves_before, 0);

    // Past 100 ms (5 more pumps = +80 ms, total 128 ms): exactly 1 side-effect wave fires.
    for _ in 0..5 {
        app.pump();
    }
    assert_eq!(app.state().navigation.side_effects, PendingChatSideEffects::Idle);
    assert_eq!(app.state().navigation.side_effect_waves - waves_before, 1, "expected exactly 1 settled wave");
}

#[test]
fn escape_and_chat_delete_cancel_pending_navigation_and_side_effects() {
    let mut app = seed_chats(12, 0);
    let waves_before = app.state().navigation.side_effect_waves;

    // 1. Escape in the same frame batch cancels queued held-key navigation before flush.
    app.h.rt.repeat_key(chat_next_event());
    app.h.rt.repeat_key(chat_next_event());
    app.h.rt.key(escape_event());
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("nav-00"), "Escape cancels queued nav before flush");
    assert_eq!(app.state().navigation.queue, ChatNavQueue::Idle);
    assert_eq!(app.state().navigation.side_effects, PendingChatSideEffects::Idle);

    // 2. Escape after flush cancels armed 100 ms side effects so they never fire.
    for _ in 0..3 {
        app.h.rt.repeat_key(chat_next_event());
    }
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("nav-03"));
    assert!(app.state().navigation.side_effects.is_armed());
    app.h.rt.key(escape_event());
    for _ in 0..10 {
        app.pump();
    }
    assert_eq!(app.state().navigation.side_effects, PendingChatSideEffects::Idle);
    assert_eq!(app.state().navigation.side_effect_waves - waves_before, 0, "Escape cancelled pending side effects");

    // 3. Deleting the target chat cancels its pending side effects cleanly.
    for _ in 0..2 {
        app.h.rt.repeat_key(chat_next_event());
    }
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("nav-05"));
    assert!(app.state().navigation.side_effects.is_armed());
    app.h.update(|s, _| {
        aiden_shell::host::SidebarHost::delete_chat(s, "nav-05").expect("delete nav-05");
    });
    assert_eq!(app.state().navigation.side_effects, PendingChatSideEffects::Idle);
    for _ in 0..10 {
        app.pump();
    }
    assert_eq!(
        app.state().navigation.side_effect_waves - waves_before,
        0,
        "chat delete cancelled pending side effects"
    );
}

#[test]
fn is_managed_worktree_matches_linear_scan_on_300_worktrees() {
    let app = seed_chats(2, 300);
    let state = app.state();
    assert_eq!(state.workspaces.len(), 301);
    assert_eq!(state.navigation.workspaces_by_id.len(), 301);
    assert_eq!(state.navigation.managed_worktree_ids.len(), 300);

    for ws in &state.workspaces {
        let linear = state.workspaces.iter().any(|w| w.id == ws.id && w.managed_worktree);
        assert_eq!(
            aiden_desktop::worktree_delete::is_managed_worktree(state, &ws.id),
            linear,
            "mismatch for {}",
            ws.id
        );
        assert_eq!(state.workspace_by_id(&ws.id).map(|w| w.id.as_str()), Some(ws.id.as_str()));
    }
    assert!(!aiden_desktop::worktree_delete::is_managed_worktree(state, E2E_WORKSPACE_ID));
    assert!(!aiden_desktop::worktree_delete::is_managed_worktree(state, "does-not-exist"));
}

#[test]
fn held_key_repeat_in_inbox_view_stays_in_inbox_order_and_coalesces() {
    let mut app = seed_chats(8, 0);
    // Switch to Inbox view and pin two chats (`nav-06`, `nav-04`) so Inbox order puts pinned
    // rows first — distinctly different from Workspaces chronological order (`nav-00..nav-07`).
    app.h.update(|s, _| {
        s.shell.view = aiden_shell_core::sidebar::organize::SidebarView::Inbox;
        aiden_desktop::dock_badge::apply_triage(s, "nav-06", aiden_shell_core::inbox::InboxTriageKind::Pin, None);
        aiden_desktop::dock_badge::apply_triage(s, "nav-04", aiden_shell_core::inbox::InboxTriageKind::Pin, None);
        s.sync();
    });
    app.pump();

    let inbox_order = aiden_shell::sidebar::SidebarModel::of(app.state()).selectable;
    assert!(inbox_order.len() >= 5, "expected >=5 inbox rows, got {inbox_order:?}");
    // Pinned rows lead Inbox order, differing from Workspaces order (`nav-00`, `nav-01`, ...).
    assert!(
        inbox_order[0] == "nav-04" || inbox_order[0] == "nav-06",
        "expected pinned row first in Inbox order, got {inbox_order:?}"
    );

    // Start on the first Inbox row and settle.
    let first = inbox_order[0].clone();
    app.h.update(|s, _| s.navigate(Route::Chat { chat_id: first.clone() }));
    app.h.update(|_, tx| tx.blur());
    app.pump();
    app.pump();

    let opens_before = app.state().navigation.route_opens;
    let waves_before = app.state().navigation.side_effect_waves;

    // 1 fresh tap + 3 held repeats in Inbox view must follow Inbox order (`inbox_order[4]`).
    app.h.rt.key(chat_next_event());
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some(inbox_order[1].as_str()), "tap 1 follows Inbox order");
    // Let tap 1's ArmedImmediate wave settle before starting the held-repeat burst.
    app.pump();
    assert_eq!(app.state().navigation.side_effect_waves - waves_before, 1);

    let waves_before_repeats = app.state().navigation.side_effect_waves;
    for _ in 0..3 {
        app.h.rt.repeat_key(chat_next_event());
    }
    app.pump();
    assert_eq!(
        app.state().open_chat_id(),
        Some(inbox_order[4].as_str()),
        "held repeats must stay in Inbox order ({inbox_order:?}), not fall back to Workspaces order"
    );
    // 1 route open from the fresh tap + 1 coalesced route open from the 3 repeats = 2 total.
    assert_eq!(app.state().navigation.route_opens - opens_before, 2);
    assert_eq!(app.state().navigation.side_effect_waves - waves_before_repeats, 0);

    // After 100 ms settle: 1 side-effect wave fires for the final Inbox target.
    for _ in 0..8 {
        app.pump();
    }
    assert_eq!(app.state().navigation.side_effects, PendingChatSideEffects::Idle);
    assert_eq!(app.state().navigation.side_effect_waves - waves_before_repeats, 1);
}

#[test]
fn held_key_history_back_and_forward_coalesce_to_one_traversal() {
    let mut app = seed_chats(6, 0);
    // Build a 5-entry history stack: nav-00 -> nav-01 -> nav-02 -> nav-03 -> nav-04.
    for i in 1..=4 {
        let id = format!("nav-{i:02}");
        app.h.update(|s, _| s.navigate(Route::Chat { chat_id: id.clone() }));
        app.pump();
    }
    app.h.update(|_, tx| tx.blur());
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("nav-04"));

    let opens_before = app.state().navigation.route_opens;
    let waves_before = app.state().navigation.side_effect_waves;

    // 3 rapid held `navigate.back` repeats coalesce into 1 traversal straight to nav-01.
    for _ in 0..3 {
        app.h.rt.repeat_key(navigate_back_event());
    }
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("nav-01"));
    assert_eq!(app.state().navigation.route_opens - opens_before, 1);
    assert_eq!(app.state().navigation.side_effect_waves - waves_before, 0);

    // 10 rapid held `navigate.forward` repeats clamp cleanly at nav-04 in 1 traversal.
    for _ in 0..10 {
        app.h.rt.repeat_key(navigate_forward_event());
    }
    app.pump();
    assert_eq!(app.state().open_chat_id(), Some("nav-04"));
    assert_eq!(app.state().navigation.route_opens - opens_before, 2);

    // Settle past 100 ms: exactly 1 side-effect wave fires.
    for _ in 0..8 {
        app.pump();
    }
    assert_eq!(app.state().navigation.side_effects, PendingChatSideEffects::Idle);
    assert_eq!(app.state().navigation.side_effect_waves - waves_before, 1);
}
