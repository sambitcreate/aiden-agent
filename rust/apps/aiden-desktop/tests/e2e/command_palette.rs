//! port-of: renderer/components/command-palette.test.tsx

use aiden_desktop::command_palette::{
    PALETTE_CONTENT_KEY, PALETTE_INPUT_KEY, PALETTE_LIVE_KEY, PaletteMode, SHOW_MORE_CHATS_ID, items_listing,
    resolved_selected_id,
};
use aiden_e2e::{AppHarness, Options};
use aiden_shared::text_match::marked_parts;
use serde_json::json;

const NOVEMBER_2026_MS: f64 = 1_794_413_460_000.0; // 2026-11-11

fn open_chat_search(chats: Vec<(&str, &str, f64)>) -> AppHarness {
    let mut app = AppHarness::launch(Options::default().with_workspace("Project"));
    app.finish_lm_studio_onboarding();
    let ws_id = app.state().workspaces.first().map(|w| w.id.clone()).unwrap_or_else(|| "ws-1".to_owned());
    // The chat store keeps its index in memory once anything has read it (TS `enterShared` only
    // re-reads when index.json's stamp changes), so chats written straight to disk while the app runs
    // stay unseen. Seed them on disk between launches, as a profile that already has them.
    let mut app = app.relaunch_with(|profile| {
        let chats_dir = profile.paths.user_data.join("chats");
        std::fs::create_dir_all(&chats_dir).unwrap();
        for (id, title, ts) in chats {
            let chat = json!({
                "id": id,
                "workspaceId": ws_id,
                "title": title,
                "createdAt": ts,
                "updatedAt": ts,
                "messages": [
                    { "id": format!("{id}-m1"), "role": "user", "content": title, "createdAt": ts }
                ]
            });
            std::fs::write(chats_dir.join(format!("{id}.json")), chat.to_string()).unwrap();
        }
    });
    app.h.update(|s, _| {
        s.reload_chats();
        s.sync();
    });
    app.h.settle();

    // Open Command Palette via the real ⌘K shortcut and enter Search chats mode.
    app.press("mod+k");
    app.wait_until("palette open", |a| a.h.by_key(PALETTE_CONTENT_KEY).is_some());
    app.fill(PALETTE_INPUT_KEY, "Search chats");
    app.click_role("option", "Search chats");
    app.wait_until("Search chats mode", |a| {
        a.state().command_palette.as_ref().is_some_and(|p| p.mode == PaletteMode::Chats)
            && a.role("combobox", "Search chats").is_some()
    });
    app
}

fn option_nodes(app: &AppHarness) -> Vec<aiden_rune_test::Node> {
    let Some(list) = app.h.by_key("command-palette-list") else {
        return Vec::new();
    };
    app.within(&list.info.path, "option")
}

fn option_names(app: &AppHarness) -> Vec<String> {
    option_nodes(app).into_iter().map(|n| n.name().unwrap_or_default().to_owned()).collect()
}

fn live_text(app: &AppHarness) -> String {
    app.h.by_key(PALETTE_LIVE_KEY).and_then(|n| n.info.text.clone()).unwrap_or_default()
}

/// ts: chat search ranks title matches and highlights the matched part
#[test]
fn chat_search_ranks_title_matches_and_highlights_the_matched_part() {
    let mut app = open_chat_search(vec![
        ("a", "Notes about deploys", NOVEMBER_2026_MS),
        ("b", "Deploy checklist", NOVEMBER_2026_MS),
        ("c", "Weekly review", NOVEMBER_2026_MS),
    ]);
    app.fill(PALETTE_INPUT_KEY, "deploy");
    app.h.settle();

    let names = option_names(&app);
    assert_eq!(names.len(), 2);
    // The title that starts with the query comes first.
    assert!(names[0].starts_with("Deploy checklist"), "got {:?}", names[0]);
    assert!(names[1].starts_with("Notes about deploys"), "got {:?}", names[1]);

    let listing = items_listing(app.state(), app.state().command_palette.as_ref().unwrap());
    let marks: Vec<String> = listing
        .items
        .iter()
        .flat_map(|item| {
            listing.ranges.get(&item.id).map(|ranges| marked_parts(&item.label, ranges)).unwrap_or_default()
        })
        .collect();
    assert_eq!(marks, vec!["Deploy", "deploy"]);
}

/// ts: a chat's date is not searchable, so a day number doesn't match every chat
#[test]
fn a_chats_date_is_not_searchable_so_a_day_number_doesnt_match_every_chat() {
    let mut app =
        open_chat_search(vec![("a", "Trip planning", NOVEMBER_2026_MS), ("b", "Budget for Q11", NOVEMBER_2026_MS)]);
    app.fill(PALETTE_INPUT_KEY, "11");
    app.h.settle();

    // Both chats were last updated on 11 November; only the title with "11" matches.
    let names = option_names(&app);
    assert_eq!(names.len(), 1);
    assert!(names[0].starts_with("Budget for Q11"), "got {:?}", names[0]);
}

/// ts: the result count is announced once typing pauses
#[test]
fn the_result_count_is_announced_once_typing_pauses() {
    let mut app = open_chat_search(vec![
        ("a", "Alpha", NOVEMBER_2026_MS),
        ("b", "Alpine", NOVEMBER_2026_MS),
        ("c", "Beta", NOVEMBER_2026_MS),
    ]);
    app.fill(PALETTE_INPUT_KEY, "alp");
    app.h.settle();

    assert!(app.h.by_key(PALETTE_LIVE_KEY).is_some());
    assert_eq!(live_text(&app), "");
    // Typing pauses for 550 ms.
    app.advance_clock(550);
    assert_eq!(live_text(&app), "2 results");
}

/// ts: a long chat list shows a page of chats and a Show more row that reveals the rest
#[test]
fn a_long_chat_list_shows_a_page_of_chats_and_a_show_more_row_that_reveals_the_rest() {
    let many_owned: Vec<(String, String, f64)> = (0..70)
        .map(|index| (format!("c{index}"), format!("Chat {index:02}"), NOVEMBER_2026_MS - index as f64))
        .collect();
    let many_refs: Vec<(&str, &str, f64)> =
        many_owned.iter().map(|(id, title, ts)| (id.as_str(), title.as_str(), *ts)).collect();
    let mut app = open_chat_search(many_refs);

    // New chat, the 50 newest chats, then Show more.
    let names = option_names(&app);
    assert_eq!(names.len(), 52);
    assert_eq!(names[51], "Show 20 more, 20 not shown");
    assert!(!names.iter().any(|n| n.starts_with("Chat 50")));
    assert!(app.h.by_key(&format!("palette-opt-{SHOW_MORE_CHATS_ID}")).is_some());

    app.press("End");
    app.h.settle();
    let sel_before = {
        let pal = app.state().command_palette.as_ref().unwrap();
        let listing = items_listing(app.state(), pal);
        resolved_selected_id(&listing.items, pal.selected_id.as_deref())
    };
    assert_eq!(sel_before.as_deref(), Some(SHOW_MORE_CHATS_ID));

    app.press("Enter");
    app.h.settle();

    // Every chat is reachable, and the first one revealed takes Show more's place.
    let names_after = option_names(&app);
    assert_eq!(names_after.len(), 71);
    let sel_after = {
        let pal = app.state().command_palette.as_ref().unwrap();
        let listing = items_listing(app.state(), pal);
        resolved_selected_id(&listing.items, pal.selected_id.as_deref())
    };
    assert_eq!(sel_after.as_deref(), Some("chat:c50"));
    assert!(app.h.by_key(PALETTE_INPUT_KEY).is_some(), "Show more keeps the palette open");

    // A new query starts from one page again, and the count names every match (New chat matches too).
    app.fill(PALETTE_INPUT_KEY, "chat");
    app.h.settle();
    let names_query = option_names(&app);
    assert_eq!(names_query.len(), 52);
    assert!(names_query[51].starts_with("Show 20 more"));

    app.advance_clock(550);
    assert_eq!(live_text(&app), "71 results");
}

/// ts: a long model list paginates at 50 rows and reveals the rest via Show more
///
/// The model in use is in the list wherever it stands (`limitRows` with `keep`).
#[test]
fn a_long_model_list_shows_fifty_models_the_one_in_use_and_a_show_more_row() {
    let mut app = open_chat_search(vec![("c0", "Chat", NOVEMBER_2026_MS)]);
    app.h.update(|s, _| {
        let provider = s.providers.list.iter_mut().find(|p| p.id == s.providers.selection.provider_id).expect("one");
        provider.models = (0..70).map(|index| format!("model-{index:02}")).collect();
        s.providers.list.retain(|p| p.id == s.providers.selection.provider_id);
        s.providers.selection.model = "model-60".to_owned();
        let palette = s.command_palette.as_mut().expect("open");
        palette.mode = PaletteMode::Models;
        palette.selected_id = None;
    });
    app.h.settle();
    let names = option_names(&app);
    assert_eq!(names.len(), 52, "{names:?}");
    assert_eq!(names[51], "Show 19 more, 19 not shown");
    assert!(names[50].contains("60") && !names.iter().any(|name| name.contains("50")), "{names:?}");

    app.press("End");
    app.press("Enter");
    app.h.settle();
    let names = option_names(&app);
    assert_eq!(names.len(), 70);
    assert!(names[50].contains("50"), "{names:?}");
}
