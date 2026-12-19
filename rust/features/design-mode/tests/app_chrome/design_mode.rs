//! port-of: renderer/lib/design-mode.test.tsx

use std::rc::Rc;

use aiden_design_core::element_chips::{ChipFrameKind, DesignChip, DesignElementChip};
use aiden_design_core::schema::DesignColorScheme;
use aiden_feature_design_mode::app_chrome::design_mode::{
    ChatDesignMeta, ConsistencyCheckRecord, DesignModeCapabilities, DesignModeSaveOutcome, DesignModeSource,
    DesignModeStore, WorkspaceDesignMeta, WorkspaceLookup, design_mode_available,
};
use aiden_feature_design_mode::app_chrome::top_bar::design_mode_toggle_view;
use aiden_feature_design_mode::canvas_core::element_chip_store::ElementChipStore;
use aiden_keymap::KeyboardPlatform;
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::components::toast_view::toaster;
use aiden_ui::motion::Motion;
use aiden_ui::{Pal, Type};
use rune::{Cx, El, col};

const ON: DesignModeCapabilities = DesignModeCapabilities { design_mode: true };
const OFF: DesignModeCapabilities = DesignModeCapabilities { design_mode: false };

fn make_workspace() -> WorkspaceDesignMeta {
    WorkspaceDesignMeta {
        id: "site".to_owned(),
        name: "site".to_owned(),
        folder_path: Some("/Users/person/site".to_owned()),
        no_workspace: false,
    }
}

fn make_chat(id: &str, title: &str, design_mode: Option<bool>) -> ChatDesignMeta {
    let mut c = ChatDesignMeta::project(id, title, "site");
    c.design_mode = design_mode;
    c
}

fn make_store(design_mode_cap: bool) -> DesignModeStore {
    let shared_chips = ElementChipStore::new();
    let mut store = DesignModeStore::with_chip_store(design_mode_cap, shared_chips);
    let c1 = make_chat("chat-1", "Landing hero", None);
    let c2 = make_chat("chat-2", "Pricing", None);
    store.set_workspaces(Some(vec![make_workspace()]));
    store.set_chat(c1.clone());
    store.set_sidebar_chats(vec![c1, c2]);
    store
}

fn element_chip(id: &str) -> DesignChip {
    DesignChip::Element(DesignElementChip {
        id: id.to_owned(),
        frame_id: "app-1".to_owned(),
        frame_title: "App".to_owned(),
        frame_kind: ChipFrameKind::App,
        route: Some("/".to_owned()),
        component_file: None,
        export_name: None,
        file: None,
        viewport: None,
        design_width: None,
        look: DesignColorScheme::Light,
        component: None,
        owners: Vec::new(),
        source: None,
        selector: format!("#{id}"),
        tag: "div".to_owned(),
        text: String::new(),
    })
}

fn chip_ids(store: &DesignModeStore, chat_id: &str) -> Vec<String> {
    store.chip_store.peek(chat_id).map(|p| p.chips.into_iter().map(|c| c.id().to_owned()).collect()).unwrap_or_default()
}

struct DesignModeHarnessState {
    store: DesignModeStore,
    chat_id: String,
}

fn design_mode_view(s: &DesignModeHarnessState, _cx: &mut Cx<DesignModeHarnessState>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 13.0);
    let m = Motion::new(true);
    let controls = s.store.controls(Some(&s.chat_id));
    let on_toggle =
        Rc::new(|st: &mut DesignModeHarnessState, enabled: bool, source: DesignModeSource, _: &mut rune::Tx| {
            let cid = st.chat_id.clone();
            let _ = st.store.set(&cid, enabled, source);
        });
    let mut root = col().w_full().h_full().fill(p.window_base);
    if let Some(btn) =
        design_mode_toggle_view(Some(&s.chat_id), controls.as_ref(), KeyboardPlatform::Darwin, None, on_toggle, &p, &t)
    {
        root = root.child(btn);
    }
    root.child(toaster(&s.store.toasts, 600.0, Rc::new(|_: &mut DesignModeHarnessState, _, _, _| {}), &m, &p, &t))
}

/// ts: design mode is offered only for project chats while the capability is on
#[test]
fn design_mode_offered_only_for_project_chats_while_capability_is_on() {
    let folder = make_workspace();
    let plain = make_chat("chat-1", "Landing hero", None);
    assert!(!design_mode_available(Some(&plain), OFF, WorkspaceLookup::Loaded(&folder)), "capability gates it");
    assert!(!design_mode_available(None, ON, WorkspaceLookup::Unloaded));

    let mut bot = plain.clone();
    bot.bot_id = Some("bot-1".to_owned());
    assert!(!design_mode_available(Some(&bot), ON, WorkspaceLookup::Loaded(&folder)), "Bot chat");

    let mut assistant = plain.clone();
    assistant.workspace_id = Some("assistant".to_owned());
    assert!(!design_mode_available(Some(&assistant), ON, WorkspaceLookup::Loaded(&folder)), "Assistant chat");

    let mut owned = plain.clone();
    owned.owner_kind = Some("design-project".to_owned());
    assert!(!design_mode_available(Some(&owned), ON, WorkspaceLookup::Loaded(&folder)), "feature-owned chat");

    let no_folder =
        WorkspaceDesignMeta { id: "nf".to_owned(), name: "nf".to_owned(), folder_path: None, no_workspace: false };
    assert!(!design_mode_available(Some(&plain), ON, WorkspaceLookup::Loaded(&no_folder)), "workspace with no folder");
    assert!(!design_mode_available(Some(&plain), ON, WorkspaceLookup::Missing), "workspace that no longer exists");
    assert!(design_mode_available(Some(&plain), ON, WorkspaceLookup::Loaded(&folder)), "folder workspace");

    let mut no_ws_chat = plain.clone();
    no_ws_chat.workspace_id = None;
    let no_ws = WorkspaceDesignMeta {
        id: "default".to_owned(),
        name: "No workspace".to_owned(),
        folder_path: Some("/tmp/chats/x".to_owned()),
        no_workspace: true,
    };
    assert!(
        design_mode_available(Some(&no_ws_chat), ON, WorkspaceLookup::Loaded(&no_ws)),
        "No workspace chat in Aiden's own folder"
    );
    assert!(
        design_mode_available(Some(&plain), ON, WorkspaceLookup::Unloaded),
        "unloaded workspace list does not hide it"
    );
}

/// ts: toggling flips the layout before the save answers, then keeps the saved value
#[test]
fn toggling_flips_layout_before_save_answers_then_keeps_saved_value() {
    let mut h = Harness::mount(
        DesignModeHarnessState { store: make_store(true), chat_id: "chat-1".to_owned() },
        design_mode_view,
        (600.0, 300.0),
        false,
    );
    assert!(h.state().store.available(Some("chat-1")));
    assert!(!h.state().store.is_on(Some("chat-1")));

    let mut save_id = None;
    h.update(|s, _| save_id = s.store.toggle("chat-1", DesignModeSource::Toggle));
    let save_id = save_id.expect("save queued");
    assert!(h.state().store.is_on(Some("chat-1")), "on before the IPC promise resolves");
    assert_eq!(h.state().store.listed_chat("chat-1").and_then(|c| c.design_mode), Some(true));
    assert_eq!(h.state().store.listed_chat("chat-1").map(|c| c.title.as_str()), Some("Landing hero"));
    assert_eq!(h.state().store.listed_chat("chat-2").and_then(|c| c.design_mode), None);

    h.update(|s, _| {
        s.store
            .settle_save(save_id, DesignModeSaveOutcome::Saved(Some(make_chat("chat-1", "Landing hero", Some(true)))));
    });
    assert!(h.state().store.is_on(Some("chat-1")));
}

/// ts: a refused save puts the previous layout back and says why once
#[test]
fn refused_save_puts_previous_layout_back_and_says_why_once() {
    let mut h = Harness::mount(
        DesignModeHarnessState { store: make_store(true), chat_id: "chat-1".to_owned() },
        design_mode_view,
        (600.0, 300.0),
        false,
    );
    let mut save_id = None;
    h.update(|s, _| save_id = s.store.set("chat-1", true, DesignModeSource::Shortcut));
    assert_eq!(h.state().store.chat("chat-1").and_then(|c| c.design_mode), Some(true), "flipped at once");

    h.update(|s, _| {
        s.store.settle_save(
            save_id.expect("save queued"),
            DesignModeSaveOutcome::Error("Design mode is available in project chats only.".to_owned()),
        );
    });
    assert!(!h.state().store.is_on(Some("chat-1")));
    assert_eq!(h.state().store.listed_chat("chat-1").and_then(|c| c.design_mode), None);
    let matching: Vec<_> = h
        .elements()
        .into_iter()
        .filter(|e| e.text.as_deref() == Some("Design mode is available in project chats only."))
        .collect();
    assert_eq!(matching.len(), 1);
}

/// ts: another window turning design mode off reaches this one
#[test]
fn another_window_turning_design_mode_off_reaches_this_one() {
    let mut store = make_store(true);
    store.set_chat(make_chat("chat-1", "Landing hero", Some(true)));
    assert!(store.is_on(Some("chat-1")));
    store.apply_broadcast("chat-1", false);
    assert!(!store.is_on(Some("chat-1")));
    assert_eq!(store.chat("chat-1").map(|c| c.title.as_str()), Some("Landing hero"), "the title stays");
}

/// ts: a sidebar row follows another window's change even with no chat open
#[test]
fn sidebar_row_follows_another_windows_change_even_with_no_chat_open() {
    let mut store = make_store(true);
    store.apply_broadcast("chat-2", true);
    assert_eq!(store.listed_chat("chat-2").and_then(|c| c.design_mode), Some(true));
    assert_eq!(store.listed_chat("chat-2").map(|c| c.title.as_str()), Some("Pricing"));
    assert_eq!(store.listed_chat("chat-1").and_then(|c| c.design_mode), None);

    store.set_chat(make_chat("chat-2", "Pricing", Some(true)));
    store.apply_broadcast("chat-2", false);
    assert_eq!(store.listed_chat("chat-2").and_then(|c| c.design_mode), None);
    assert_eq!(store.chat("chat-2").and_then(|c| c.design_mode), None);
}

/// ts: another window's change that lands while ours is saving wins once ours settles
#[test]
fn another_windows_change_landing_while_ours_is_saving_wins_once_ours_settles() {
    let mut store = make_store(true);
    let save_id = store.set("chat-1", true, DesignModeSource::Toggle).expect("save queued");
    assert!(store.is_on(Some("chat-1")));

    store.apply_broadcast("chat-1", false);
    assert!(store.is_on(Some("chat-1")), "our change still shows while saving");

    store.settle_save(save_id, DesignModeSaveOutcome::Saved(Some(make_chat("chat-1", "Landing hero", Some(true)))));
    assert!(!store.is_on(Some("chat-1")), "the later change is not dropped");
    assert_eq!(store.listed_chat("chat-1").and_then(|c| c.design_mode), None);
}

/// ts: a newer change of ours beats a broadcast that arrived before it
#[test]
fn newer_change_of_ours_beats_earlier_broadcast() {
    let mut store = make_store(true);
    let first = store.set("chat-1", true, DesignModeSource::Toggle).expect("first save");
    store.apply_broadcast("chat-1", true);
    assert!(store.is_on(Some("chat-1")));

    let second = store.set("chat-1", false, DesignModeSource::Toggle).expect("second save");
    store.settle_save(first, DesignModeSaveOutcome::Saved(Some(make_chat("chat-1", "Landing hero", Some(true)))));
    store.settle_save(second, DesignModeSaveOutcome::Saved(Some(make_chat("chat-1", "Landing hero", None))));
    assert_eq!(store.chat("chat-1").and_then(|c| c.design_mode), None);
    assert!(!store.is_on(Some("chat-1")), "the person's last choice stays");
}

/// ts: only an entry the person starts asks the layout to make room, and only once
#[test]
fn only_entry_person_starts_asks_layout_to_make_room_and_only_once() {
    let mut store = make_store(true);
    store.apply_broadcast("chat-1", true);
    assert!(store.is_on(Some("chat-1")));
    assert_eq!(store.consume_pending_design_entry("chat-1"), None, "a broadcast is not an entry");

    store.apply_broadcast("chat-1", false);
    assert!(!store.is_on(Some("chat-1")));
    let s1 = store.set("chat-1", true, DesignModeSource::Slash).expect("save");
    assert_eq!(store.consume_pending_design_entry("chat-1"), Some(DesignModeSource::Slash));
    assert_eq!(store.consume_pending_design_entry("chat-1"), None, "it is used up");
    store.settle_save(s1, DesignModeSaveOutcome::Saved(Some(make_chat("chat-1", "Landing hero", Some(true)))));

    let s2 = store.set("chat-1", false, DesignModeSource::Toggle).expect("save");
    let s3 = store.set("chat-1", true, DesignModeSource::Shortcut).expect("save");
    let s4 = store.set("chat-1", false, DesignModeSource::Shortcut).expect("save");
    assert_eq!(store.consume_pending_design_entry("chat-1"), None, "leaving again cancels an unused entry");
    store.settle_save(s2, DesignModeSaveOutcome::Saved(Some(make_chat("chat-1", "Landing hero", None))));
    store.settle_save(s3, DesignModeSaveOutcome::Saved(Some(make_chat("chat-1", "Landing hero", Some(true)))));
    store.settle_save(s4, DesignModeSaveOutcome::Saved(Some(make_chat("chat-1", "Landing hero", None))));
    assert!(!store.is_on(Some("chat-1")));
}

/// ts: with the capability off nothing is offered and nothing is saved
#[test]
fn with_capability_off_nothing_offered_and_nothing_saved() {
    let mut store = make_store(false);
    store.set_chat(make_chat("chat-1", "Landing hero", Some(true)));
    let save = store.toggle("chat-1", DesignModeSource::Slash);
    assert!(!store.available(Some("chat-1")));
    assert!(!store.is_on(Some("chat-1")));
    assert_eq!(save, None);
    assert!(store.pending_saves().is_empty());
}

/// ts: design mode confirmed off clears the chat's chips; another chat's stay
#[test]
fn design_mode_confirmed_off_clears_chats_chips_and_keeps_others() {
    let mut store = make_store(true);
    store.set_chat(make_chat("chat-1", "Landing hero", Some(true)));
    store.add_chip("chat-1", "site", element_chip("a"));
    store.add_chip("chat-2", "site", element_chip("b"));
    store.set_consistency_result(
        "chat-1",
        "page-1",
        ConsistencyCheckRecord { page_id: "page-1".to_owned(), checked_frames: 1 },
    );
    store.set_consistency_result(
        "chat-2",
        "page-1",
        ConsistencyCheckRecord { page_id: "page-1".to_owned(), checked_frames: 1 },
    );

    let save_id = store.set("chat-1", false, DesignModeSource::Toggle).expect("save");
    assert!(!store.is_on(Some("chat-1")));
    assert_eq!(chip_ids(&store, "chat-1"), vec!["a".to_owned()], "an off still in flight keeps them");
    assert!(store.consistency_result("chat-1", "page-1").is_some());

    store.settle_save(save_id, DesignModeSaveOutcome::Saved(Some(make_chat("chat-1", "Landing hero", None))));
    assert!(chip_ids(&store, "chat-1").is_empty());
    assert_eq!(chip_ids(&store, "chat-2"), vec!["b".to_owned()]);
    assert!(store.consistency_result("chat-1", "page-1").is_none(), "the chat's check results go");
    assert!(store.consistency_result("chat-2", "page-1").is_some());
}

/// ts: a broadcast that turns it off clears them
#[test]
fn broadcast_that_turns_it_off_clears_chips() {
    let mut store = make_store(true);
    store.set_chat(make_chat("chat-1", "Landing hero", Some(true)));
    store.add_chip("chat-1", "site", element_chip("a"));
    store.apply_broadcast("chat-1", true);
    assert_eq!(chip_ids(&store, "chat-1"), vec!["a".to_owned()], "a broadcast that it's on keeps them");
    store.apply_broadcast("chat-1", false);
    assert!(chip_ids(&store, "chat-1").is_empty());
}

/// ts: a broadcast deferred behind an in-flight change clears them when it lands
#[test]
fn broadcast_deferred_behind_inflight_change_clears_chips_when_it_lands() {
    let mut store = make_store(true);
    let save_id = store.set("chat-1", true, DesignModeSource::Toggle).expect("save");
    assert!(store.is_on(Some("chat-1")));
    store.add_chip("chat-1", "site", element_chip("a"));
    store.apply_broadcast("chat-1", false);
    assert_eq!(chip_ids(&store, "chat-1"), vec!["a".to_owned()], "deferred while ours saves");
    store.settle_save(save_id, DesignModeSaveOutcome::Saved(Some(make_chat("chat-1", "Landing hero", Some(true)))));
    assert!(chip_ids(&store, "chat-1").is_empty());
}

/// ts: an off that fails and reverts keeps them
#[test]
fn off_that_fails_and_reverts_keeps_chips() {
    let mut store = make_store(true);
    store.set_chat(make_chat("chat-1", "Landing hero", Some(true)));
    store.add_chip("chat-1", "site", element_chip("a"));
    let save_id = store.set("chat-1", false, DesignModeSource::Toggle).expect("save");
    store.settle_save(save_id, DesignModeSaveOutcome::Error("Couldn't save.".to_owned()));
    assert!(store.is_on(Some("chat-1")), "reverted");
    assert_eq!(chip_ids(&store, "chat-1"), vec!["a".to_owned()]);
}
