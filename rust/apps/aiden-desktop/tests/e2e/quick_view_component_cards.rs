//! port-of: renderer/components/quick-view-cards.test.tsx
//!
//! Quick View's cards outside Git, so Changes stays away. The TS cases stub the panel context;
//! these run a chat that really has a context projection and a finished subagent run.

use aiden_desktop::environment_ui::EnvironmentTab;
use aiden_desktop::quick_view::{
    QUICK_VIEW_CONTEXT_OPEN_KEY, QUICK_VIEW_LAYOUT_STORAGE_KEY, QUICK_VIEW_OPEN_FOLDER_KEY, QUICK_VIEW_STATUS_KEY,
    QUICK_VIEW_SUBAGENTS_OPEN_KEY, QUICK_VIEW_TOGGLE_KEY, QuickViewLayout, QuickViewSectionId,
};
use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::Value;

fn launch(options: Options) -> AppHarness {
    let mut app = AppHarness::launch(Options { viewport: (1400.0, 900.0), ..options.with_workspace("aiden") });
    app.finish_lm_studio_onboarding();
    app
}

/// Visible cards in order, named by their reorder grips ("Move Context").
pub(crate) fn card_titles(app: &AppHarness) -> Vec<String> {
    app.h
        .elements()
        .into_iter()
        .filter(|e| !e.inert && !e.exiting && e.role == "button")
        .filter_map(|e| e.label.as_deref().and_then(|l| l.strip_prefix("Move ")).map(str::to_owned))
        .filter(|title| QuickViewSectionId::ALL.iter().any(|id| id.title() == title))
        .collect()
}

/// A chat whose one scout has finished.
fn run_scout(app: &mut AppHarness) {
    let prompt = "Quick View cards: send a scout.";
    let child = app.provider.enqueue_streamed_reply("Scout the repo for Quick View").expect("enqueue the scout");
    child.push("Nothing unusual.");
    child.finish(false);
    let arguments = aiden_json::json!({
        "execution": "foreground",
        "tasks": [{ "role": "scout", "label": "Scout the repo", "task": "Scout the repo for Quick View" }]
    });
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: arguments.as_object().expect("arguments").clone(),
            }],
            final_text: "The scout reported back.".to_owned(),
        })
        .expect("enqueue the scenario");
    app.send(prompt);
    app.wait_until("the scout's chat settles", |a| {
        a.has_text_containing("The scout reported back.") && a.state().turns.live.is_empty()
    });
    app.wait_until("the finished run", |a| a.state().quick_view.subagent_run_count == 1);
}

/// Quick View open on a chat with a context projection and one finished run.
fn chat_with_every_card() -> AppHarness {
    let mut app = launch(Options::default());
    run_scout(&mut app);
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.wait_until("every card", |a| card_titles(a) == ["Environment", "Context", "Subagents"]);
    app
}

fn status(app: &AppHarness) -> String {
    app.h.by_key(QUICK_VIEW_STATUS_KEY).and_then(|e| e.info.text).unwrap_or_default()
}

fn saved_order(app: &AppHarness) -> Vec<&'static str> {
    let saved = aiden_desktop::ui_state::load(app.state());
    let raw = saved.get(QUICK_VIEW_LAYOUT_STORAGE_KEY).and_then(Value::as_str);
    let order = QuickViewLayout::parse(raw).order;
    order.into_iter().filter(|id| *id != QuickViewSectionId::Changes).map(QuickViewSectionId::id_str).collect()
}

fn key_disabled(app: &AppHarness, key: &str) -> bool {
    let name = app.h.by_key(key).and_then(|n| n.info.label).unwrap_or_else(|| panic!("{key} is shown"));
    app.is_disabled("button", &name)
}

/// ts: a new chat shows only the Environment card
#[test]
fn a_new_chat_shows_only_the_environment_card() {
    let mut app = launch(Options::default());
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    assert_eq!(card_titles(&app), ["Environment"]);
}

/// ts: Context appears once the chat has a context projection and opens the Context tool
#[test]
fn context_appears_once_the_chat_has_a_context_projection_and_opens_the_context_tool() {
    let mut app = launch(Options::default());
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    assert!(app.h.by_key(QUICK_VIEW_CONTEXT_OPEN_KEY).is_none());
    app.send("Start a context projection");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.wait_until("the Context card", |a| card_titles(a) == ["Environment", "Context"]);
    app.click_button("Open Context in sidebar");
    assert!(app.state().environment_ui.tools_open);
    assert_eq!(app.state().environment_ui.active_tab, EnvironmentTab::Context);
}

/// ts: Subagents appears only when enabled and the chat has a run, and opens the Subagents tool
#[test]
fn subagents_appears_only_when_enabled_and_the_chat_has_a_run_and_opens_the_subagents_tool() {
    let mut app = launch(Options::default());
    app.send("No scouts yet");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.wait_until("no Subagents card without a run", |a| card_titles(a) == ["Environment", "Context"]);
    run_scout(&mut app);
    app.wait_until("the Subagents card", |a| card_titles(a) == ["Environment", "Context", "Subagents"]);
    app.click_button("Open Subagents in sidebar");
    assert!(app.state().environment_ui.tools_open);
    assert_eq!(app.state().environment_ui.active_tab, EnvironmentTab::Subagents);

    // The same chat with subagents turned off: its stored run brings no card.
    let chat = app.state().open_chat_id().expect("the open chat").to_owned();
    let mut env = app.options().env_vars.clone();
    env.push((aiden_subagents::feature_flag::SUBAGENTS_FEATURE_FLAG.to_owned(), "0".to_owned()));
    let mut app = app.relaunch_with_env(env);
    app.h.update(|s, tx| aiden_shell::host::SidebarHost::open_chat(s, &chat, tx));
    app.wait_until("the stored answer", |a| a.has_text_containing("The scout reported back."));
    app.with_app(|s| s.environment_ui.tools_open = false);
    if !app.state().environment_ui.quick_view_open {
        app.click_key(QUICK_VIEW_TOGGLE_KEY);
    }
    app.wait_until("no Subagents card while disabled", |a| card_titles(a) == ["Environment", "Context"]);
}

/// ts: a running Git operation disables Open in sidebar but not Show in Finder
#[test]
fn a_running_git_operation_disables_open_in_sidebar_but_not_show_in_finder() {
    let mut app = chat_with_every_card();
    app.with_app(|s| s.environment_ui.git_busy = true);
    app.pump();
    assert!(key_disabled(&app, QUICK_VIEW_CONTEXT_OPEN_KEY));
    assert!(key_disabled(&app, QUICK_VIEW_SUBAGENTS_OPEN_KEY));
    assert!(!key_disabled(&app, QUICK_VIEW_OPEN_FOLDER_KEY));
}

/// ts: when the focused card goes away, focus moves to the first remaining card
#[test]
fn when_the_focused_card_goes_away_focus_moves_to_the_first_remaining_card() {
    let mut app = launch(Options::default());
    app.send("A chat with a context");
    app.wait_for_reply(aiden_e2e::E2E_ASSISTANT_RESPONSE);
    app.click_key(QUICK_VIEW_TOGGLE_KEY);
    app.wait_until("the Context card", |a| card_titles(a) == ["Environment", "Context"]);
    let context = QuickViewSectionId::Context.header_key();
    app.h.focus(&context);
    assert_eq!(app.h.focused(), Some(context));
    app.with_app(|s| s.composer_snap.context = None);
    app.wait_until("focus on the Environment card", |a| {
        card_titles(a) == ["Environment"]
            && a.h.focused().as_deref() == Some(QuickViewSectionId::Environment.header_key().as_str())
    });
}

/// ts: the grip picks a card up with Space, moves it with the arrows and Home, and drops it
#[test]
fn the_grip_picks_a_card_up_with_space_moves_it_with_the_arrows_and_home_and_drops_it() {
    let mut app = chat_with_every_card();
    let grip = QuickViewSectionId::Subagents.grip_key();
    app.h.focus(&grip);
    app.press("ArrowUp");
    assert_eq!(
        card_titles(&app),
        ["Environment", "Context", "Subagents"],
        "arrows do nothing until the card is picked up"
    );

    app.press("Space");
    assert_eq!(status(&app), "Picked up Subagents, position 3 of 3.");
    app.press("ArrowUp");
    assert_eq!(card_titles(&app), ["Environment", "Subagents", "Context"]);
    assert_eq!(status(&app), "Subagents, position 2 of 3.");
    assert_eq!(app.h.focused().as_ref(), Some(&grip), "focus stays on the moved card's grip");
    app.press("Home");
    assert_eq!(card_titles(&app), ["Subagents", "Environment", "Context"]);
    // Nothing is saved while the card is held.
    assert_eq!(saved_order(&app), ["environment", "context", "subagents"]);

    app.press("Enter");
    assert_eq!(status(&app), "Dropped Subagents at position 1 of 3.");
    assert_eq!(card_titles(&app), ["Subagents", "Environment", "Context"]);
    assert_eq!(app.h.focused().as_ref(), Some(&grip));
    assert_eq!(saved_order(&app), ["subagents", "environment", "context"]);
}

/// ts: Escape puts a held card back where it was and keeps focus on its grip
#[test]
fn escape_puts_a_held_card_back_where_it_was_and_keeps_focus_on_its_grip() {
    let mut app = chat_with_every_card();
    let grip = QuickViewSectionId::Environment.grip_key();
    app.h.focus(&grip);
    app.press("Enter");
    app.press("End");
    assert_eq!(card_titles(&app), ["Context", "Subagents", "Environment"]);
    app.press("Escape");
    assert_eq!(card_titles(&app), ["Environment", "Context", "Subagents"]);
    assert_eq!(status(&app), "Moved Environment back to position 1 of 3.");
    assert_eq!(app.h.focused().as_ref(), Some(&grip));
    // Released: the arrows no longer move it.
    app.press("ArrowDown");
    assert_eq!(card_titles(&app), ["Environment", "Context", "Subagents"]);
}

/// ts: pressing a held card's grip puts the card back before a pointer drag starts
#[test]
fn pressing_a_held_cards_grip_puts_the_card_back_before_a_pointer_drag_starts() {
    let mut app = chat_with_every_card();
    let grip = QuickViewSectionId::Subagents.grip_key();
    app.h.focus(&grip);
    app.press("Space");
    app.press("ArrowUp");
    assert_eq!(card_titles(&app), ["Environment", "Subagents", "Context"]);
    app.h.settle();
    let [x, y, w, h] = app.h.by_key(&grip).expect("the grip").info.rect;
    let (x, y) = (x + w / 2.0, y + h / 2.0);
    app.h.rt.pointer_move(x, y);
    app.h.rt.pointer_down(x, y);
    app.h.rt.frame(0.0);
    assert_eq!(card_titles(&app), ["Environment", "Context", "Subagents"]);
    app.h.rt.pointer_up(x, y);
    app.pump();
    // Released: the arrows no longer move it.
    app.h.focus(&grip);
    app.press("ArrowUp");
    assert_eq!(card_titles(&app), ["Environment", "Context", "Subagents"]);
}

/// ts: collapsing Subagents removes its ticking run list even without a transitionend
#[test]
fn collapsing_subagents_removes_its_ticking_run_list_even_without_a_transitionend() {
    let mut app = chat_with_every_card();
    let header = QuickViewSectionId::Subagents.header_key();
    // Every element counts, so a list still mounted behind a closing card would show.
    let mounted =
        |app: &AppHarness| app.h.elements().iter().any(|e| e.role == "group" && e.label.as_deref() == Some("Done, 1"));
    assert!(!mounted(&app), "a collapsed card mounts no run list");
    app.click_key(&header);
    assert!(mounted(&app));
    assert!(app.h.click(&header));
    // Rune fades a frozen, inert picture of a removed element: no live list is left to tick, and
    // the picture goes on its own.
    assert!(app.h.by_role("group", "Done, 1").is_none());
    app.h.settle();
    assert!(!mounted(&app));
}
