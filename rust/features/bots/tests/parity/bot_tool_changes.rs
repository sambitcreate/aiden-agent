//! rust-only: the unsaved switches under a Bot's Tools (`bot_tool_changes`), made to the access the Bot
//! has when they are saved.

use aiden_feature_bots::bot_access_draft::{
    BOT_WEB_SEARCH_CAPABILITY_LABEL, BotAccessDraft, BotAccessViewAccess, BotCapabilityCatalog, BotTool,
    access_draft_from_state,
};
use aiden_feature_bots::bot_tool_changes::{
    BotToolChange, BotToolStatus, bot_tool_list, switch_tool, use_every_tool, with_tool_changes,
};

use super::bot_access_draft::{catalog, custom_access, state};

fn full(web: bool) -> BotAccessDraft {
    access_draft_from_state(Some(&state(BotAccessViewAccess::Full, Some(web))), &catalog())
}

fn custom() -> BotAccessDraft {
    access_draft_from_state(Some(&state(BotAccessViewAccess::Custom(custom_access()), None)), &catalog())
}

fn status(list: &[BotToolStatus], label: &str) -> BotToolStatus {
    let mut found = list.iter().filter(|status| status.tool.label == label);
    let status = found.next().unwrap_or_else(|| panic!("no {label}: {list:?}")).clone();
    assert!(found.next().is_none(), "{label} is listed once");
    status
}

fn tool(current: &BotCapabilityCatalog, saved: &BotAccessDraft, label: &str) -> BotTool {
    status(&bot_tool_list(current, saved, &[]), label).tool
}

fn set(tool: BotTool, on: bool) -> BotToolChange {
    BotToolChange::Set { tool, on }
}

/// Mail switched off here, while Browser was switched off on the phone and Calendar was granted from a
/// card: all three hold
#[test]
fn a_switch_is_made_to_the_access_the_bot_has_by_then() {
    let current = catalog();
    let saved = full(true);
    let changes = [set(tool(&current, &saved, "Mail"), false)];
    let mut by_then = custom();
    by_then.connection_ids = vec!["conn-mail".to_owned(), "conn-cal".to_owned()];
    let next = with_tool_changes(&current, &by_then, &changes);
    assert_eq!(next, BotAccessDraft { connection_ids: vec!["conn-cal".to_owned()], ..by_then });
}

/// Web search is a switch of its own in Full access and a capability in Custom access. Off means off in
/// both, whichever other tool goes off before or after it
#[test]
fn web_search_stays_off_when_the_access_becomes_custom() {
    let current = catalog();
    let saved = full(true);
    let web = set(tool(&current, &saved, BOT_WEB_SEARCH_CAPABILITY_LABEL), false);
    let mail = set(tool(&current, &saved, "Mail"), false);
    for changes in [[web.clone(), mail.clone()], [mail, web.clone()]] {
        let next = with_tool_changes(&current, &saved, &changes);
        assert!(!next.uses_full_access);
        assert_eq!(next.other_capability_ids, ["cap-browser"], "{changes:?}");
        assert!(!status(&bot_tool_list(&current, &saved, &changes), BOT_WEB_SEARCH_CAPABILITY_LABEL).on);
    }
    let next = with_tool_changes(&current, &custom(), &[web]);
    assert!(next.other_capability_ids.is_empty(), "and when it became Custom elsewhere meanwhile");
}

/// Turning a tool back on before Save leaves nothing to save; "Use everything" replaces the switches
#[test]
fn a_switch_taken_back_is_no_change() {
    let current = catalog();
    let saved = full(true);
    let mail = tool(&current, &saved, "Mail");
    let mut changes = Vec::new();
    switch_tool(&current, &saved, &mut changes, &mail, false);
    assert_eq!(changes.len(), 1);
    switch_tool(&current, &saved, &mut changes, &mail, true);
    assert!(changes.is_empty(), "{changes:?}");

    let saved = custom();
    switch_tool(&current, &saved, &mut changes, &tool(&current, &saved, "Calendar"), true);
    use_every_tool(&saved, &mut changes);
    assert_eq!(changes, [BotToolChange::Everything]);
    let next = with_tool_changes(&current, &saved, &changes);
    assert!(next.uses_full_access && next.web_search_enabled);
    switch_tool(&current, &saved, &mut changes, &mail, false);
    let next = with_tool_changes(&current, &saved, &changes);
    assert_eq!(next.connection_ids, ["conn-cal"], "everything but Mail");
}

/// What this computer can't offer now is still listed as the Bot has it: an app that is signed out, and
/// a switch for one that is gone
#[test]
fn tools_that_are_away_stay_listed() {
    let mut current = catalog();
    let mut saved = custom();
    saved.connection_ids.push("conn-gone".to_owned());
    let list = bot_tool_list(&current, &saved, &[]);
    let old_app = status(&list, "Old app");
    assert!(old_app.on && !old_app.available);
    let mut changes = Vec::new();
    switch_tool(&current, &saved, &mut changes, &old_app.tool, false);
    let list = bot_tool_list(&current, &saved, &changes);
    let old_app = status(&list, "Old app");
    assert!(!old_app.on && !old_app.available);

    let mail = tool(&current, &saved, "Mail");
    changes = vec![set(mail, false)];
    current.connections.retain(|option| option.label != "Mail");
    let mail = status(&bot_tool_list(&current, &saved, &changes), "Mail");
    assert!(!mail.on && !mail.available);
    // The grant of an app the catalog doesn't know can be taken away too.
    let removed = status(&bot_tool_list(&current, &saved, &[]), "Removed app");
    assert!(removed.on && !removed.available);
    let next = with_tool_changes(&current, &saved, &[set(removed.tool, false)]);
    assert_eq!(next.connection_ids, ["conn-gone"]);
}
