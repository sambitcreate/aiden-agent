//! port-of: renderer/lib/bot-routes.test.ts

use std::collections::HashMap;

use aiden_shared::bots::routes::{
    BotChatParams, BotChatPath, BotHistoryState, BotLocation, BotNavigateOptions, BotRouteMemory, BotRouter,
    EnvironmentToggleTarget, bot_chat_path, bot_chat_route_bot_id, bot_list_location, bot_route_bot_id,
    environment_toggle_target, is_bots_path, sidebar_shows_bot_list,
};

/// ts: Bots pages are /bots and everything under it, and nothing that only starts with the same letters
#[test]
fn bots_pages_are_bots_and_everything_under_it_and_nothing_that_only_starts_with_the_same_letters() {
    for path in ["/bots", "/bots/", "/bots/b1", "/bots/b1/chat", "/host/h1/bots/b1/chat"] {
        assert!(is_bots_path(path), "{path}");
    }
    for path in ["/", "/botsy", "/chat/c1", "/host/h1/chat/c1", "/host/bots/chat/c1", "/settings"] {
        assert!(!is_bots_path(path), "{path}");
    }
}

/// ts: a Bot page names its Bot, and only the chat route counts as the Bot's chat
#[test]
fn a_bot_page_names_its_bot_and_only_the_chat_route_counts_as_the_bots_chat() {
    assert_eq!(bot_route_bot_id("/bots/9f0c/chat").as_deref(), Some("9f0c"));
    assert_eq!(bot_route_bot_id("/bots/9f0c").as_deref(), Some("9f0c"));
    assert_eq!(bot_route_bot_id("/bots"), None);
    assert_eq!(bot_chat_route_bot_id("/bots/9f0c/chat").as_deref(), Some("9f0c"));
    assert_eq!(bot_chat_route_bot_id("/bots/9f0c"), None);
    assert_eq!(bot_chat_route_bot_id("/bots/%E0%A4%A/chat"), None, "a malformed segment is no Bot");
    assert_eq!(
        bot_chat_path("9f0c"),
        BotChatPath { to: "/bots/$botId/chat", params: BotChatParams { bot_id: "9f0c".into() } }
    );
}

/// ts: the toggle shortcut acts on the Bot panel in a Bot chat, on nothing elsewhere in Bots, and on the workspace panel outside Bots
#[test]
fn the_toggle_shortcut_acts_on_the_bot_panel_in_a_bot_chat_on_nothing_elsewhere_in_bots_and_on_the_workspace_panel_outside_bots()
 {
    assert_eq!(environment_toggle_target("/bots/9f0c/chat"), EnvironmentToggleTarget::BotPanel);
    assert_eq!(environment_toggle_target("/bots"), EnvironmentToggleTarget::None);
    assert_eq!(environment_toggle_target("/bots/9f0c"), EnvironmentToggleTarget::None);
    assert_eq!(environment_toggle_target("/chat/c1"), EnvironmentToggleTarget::Workspace);
    assert_eq!(environment_toggle_target("/scheduled"), EnvironmentToggleTarget::Workspace);
}

/// ts: ‹ goes back to the last page outside Bots, never to a Bots page
#[test]
fn goes_back_to_the_last_page_outside_bots_never_to_a_bots_page() {
    let mut memory = BotRouteMemory::new();
    assert_eq!(memory.last_non_bot_route(), "/");
    memory.remember_route("/chat/c1?draft=1");
    memory.remember_route("/bots/9f0c/chat");
    memory.remember_route("/bots");
    assert_eq!(memory.last_non_bot_route(), "/chat/c1?draft=1");
    memory.remember_route("/scheduled#top");
    assert_eq!(memory.last_non_bot_route(), "/scheduled#top");
}

fn location(pathname: &str, state: BotHistoryState, inbox_view: bool) -> bool {
    sidebar_shows_bot_list(&BotLocation { pathname: pathname.to_owned(), search: None, state }, inbox_view)
}

/// ts: with the Inbox as the view, only an entry that asked for the Bot list shows it; other views always do on Bots pages
#[test]
fn with_the_inbox_as_the_view_only_an_entry_that_asked_for_the_bot_list_shows_it_other_views_always_do_on_bots_pages() {
    let asked = BotHistoryState::with_bot_list(true);
    let absent = BotHistoryState::absent();
    assert!(!location("/bots/9f0c/chat", absent, true), "a Bot opened from the Inbox keeps the Inbox");
    assert!(!location("/bots", absent, true), "a plain /bots, as after deleting a Bot, keeps the Inbox");
    assert!(location("/bots/9f0c/chat", asked, true));
    assert!(!location("/chat/c1", asked, true), "outside Bots it's the workspace sidebar");
    assert!(location("/bots/9f0c/chat", absent, false));
    assert!(!location("/scheduled", absent, false));
}

fn chat_nav(bot_id: &str) -> BotNavigateOptions {
    BotNavigateOptions {
        to: "/bots/$botId/chat".into(),
        params: HashMap::from([("botId".to_owned(), bot_id.to_owned())]),
        ..Default::default()
    }
}

fn list_nav() -> BotNavigateOptions {
    let location = bot_list_location();
    BotNavigateOptions { to: location.to.into(), state: location.state, ..Default::default() }
}

fn shows_list(router: &BotRouter) -> bool {
    sidebar_shows_bot_list(router.history.location(), true)
}

/// ts: an ask for the Bot list follows the person through Bots, ends when they leave, and comes back with Back
#[test]
fn an_ask_for_the_bot_list_follows_the_person_through_bots_ends_when_they_leave_and_comes_back_with_back() {
    let mut router = BotRouter::new("/chat/c1");

    // A Bot opened directly (the Inbox, a notification) is no ask.
    router.navigate(&chat_nav("9f0c"));
    assert!(!shows_list(&router));

    // The Bots entry asks; /bots then replaces itself with the last Bot, and other Bots open from the list.
    router.navigate(&list_nav());
    assert!(shows_list(&router));
    let mut replace_chat = chat_nav("9f0c");
    replace_chat.replace = true;
    router.navigate(&replace_chat);
    assert!(shows_list(&router), "the redirect to the last Bot keeps the ask");
    let mut other_chat = chat_nav("a71e");
    other_chat.search = HashMap::from([("draft".into(), "1".into())]);
    router.navigate(&other_chat);
    assert!(shows_list(&router));

    // Leaving Bots ends it, so the next Bot opened directly keeps the Inbox.
    router.navigate(&BotNavigateOptions::to("/scheduled"));
    assert_eq!(router.history.location().state.aiden_bot_list, None);
    router.navigate(&chat_nav("9f0c"));
    assert!(!shows_list(&router));

    // Back returns to the entries that asked; Forward to the one that didn't.
    router.history.back();
    router.history.back();
    assert_eq!(router.history.location().pathname, "/bots/a71e/chat");
    assert!(shows_list(&router));
    router.history.back();
    router.history.back();
    assert_eq!(router.history.location().pathname, "/bots/9f0c/chat");
    assert!(!shows_list(&router), "the Bot opened before the ask still keeps the Inbox");
    router.history.forward();
    assert!(shows_list(&router));
}

/// ts: opening the Bot that's already open adds no history entry, whether or not its entry asked for the list
#[test]
fn opening_the_bot_thats_already_open_adds_no_history_entry_whether_or_not_its_entry_asked_for_the_list() {
    let mut router = BotRouter::new("/chat/c1");
    router.navigate(&chat_nav("9f0c"));
    let plain_length = router.history.length();
    router.navigate(&chat_nav("9f0c"));
    assert_eq!(router.history.length(), plain_length);

    router.navigate(&list_nav());
    let mut replace_chat = chat_nav("9f0c");
    replace_chat.replace = true;
    router.navigate(&replace_chat);
    let asked_length = router.history.length();
    router.navigate(&chat_nav("9f0c"));
    router.navigate(&chat_nav("9f0c"));
    assert_eq!(router.history.length(), asked_length, "a row click or ⌘N on the open Bot is a no-op");
    assert!(shows_list(&router));

    // One Back still leaves the asked entry for the Bot opened before it.
    router.history.back();
    assert_eq!(router.history.location().pathname, "/bots/9f0c/chat");
    assert!(!shows_list(&router));
}

/// ts: an entry that says it isn't an ask for the list stays that way inside Bots
#[test]
fn an_entry_that_says_it_isnt_an_ask_for_the_list_stays_that_way_inside_bots() {
    let mut router = BotRouter::new("/chat/c1");
    router.navigate(&list_nav());
    let mut explicit_no = chat_nav("9f0c");
    explicit_no.state = BotHistoryState::with_bot_list(false);
    router.navigate(&explicit_no);
    assert!(!shows_list(&router));
}
