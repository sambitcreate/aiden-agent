//! Settings descriptions are one short sentence; the rest is behind the round "About ..." button
//! beside the label (#1180).

use aiden_feature_settings::reveal;
use aiden_feature_settings::search::search_index;
use aiden_settings_core::SettingsSection;

use super::{AppHarness, launched};
use crate::open_settings_section;

fn tip(app: &AppHarness) -> Option<String> {
    let tips = app.h.all_by_role("tooltip");
    (!tips.is_empty()).then(|| {
        app.h.elements().iter().filter(|e| !e.inert && !e.exiting).filter_map(|e| e.text.clone()).collect::<String>()
    })
}

/// Presses "About `topic`" and reads its text, then closes it with Escape.
fn reads_the_rest(app: &mut AppHarness, topic: &str, short: &str, rest: &str) {
    let name = format!("About {topic}");
    app.wait_until(&name, |a| a.button(&name).is_some());
    assert!(app.has_text_containing(short), "{topic}: the short description shows");
    assert!(!app.has_text_containing(rest), "{topic}: the rest waits for the button");
    let key = app.button(&name).expect("the info button").key().to_owned();
    app.h.focus(&key);
    app.press("Enter");
    app.wait_until(&format!("the text of {name}"), |a| tip(a).is_some_and(|t| t.contains(rest)));
    let [_, _, width, _] = app.h.all_by_role("tooltip")[0].info.rect;
    assert!(width > 150.0, "{topic}: the text is only {width} wide");
    app.press("Escape");
    app.wait_until(&format!("{name} to close"), |a| !a.has_text_containing(rest));
}

#[test]
fn shortened_descriptions_keep_the_rest_behind_their_info_button() {
    let mut app = launched();
    app.click_button("Settings");
    app.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    let index = search_index(app.state());
    for (row, topic, short, rest) in [
        (
            "app-controls-policy-row",
            "agent app actions",
            "Controls which app settings agents may change.",
            "Enabling features still requires your foreground choice.",
        ),
        (
            "approvals-bot-messaging-field",
            "Bot messaging",
            "Bots can ask each other for help and bring the answer back to their chat.",
            "You can still turn messaging off for any Bot in its own Settings tab.",
        ),
        (
            "limits-cache-warming-row",
            "cache warming",
            "Optional paid one-token requests keep eligible provider caches warm during long runs.",
            "Also refreshes briefly after a reply while the chat stays open.",
        ),
        (
            "cleanup",
            "transcript cleanup",
            "Sends the transcript to your chat model first",
            "Original words stay if cleanup fails.",
        ),
        (
            "dictation-dictionary",
            "replacements",
            "Rewrites words dictation gets wrong in every transcript.",
            "Matches whole words and ignores case.",
        ),
        (
            "experiments-chat-bubbles-field",
            "chat bubbles",
            "instead of the classic chat stream.",
            "Includes a left scrubber rail",
        ),
        (
            "quick-chat-keep-open-on-blur-row",
            "Quick Chat pinning",
            "Keep Quick Chat pinned on screen after sending a message while switching apps.",
            "Press Escape or the close button to hide the pinned conversation.",
        ),
        (
            "appearance-work-details-row",
            "work details",
            "Choose how much tool activity to show.",
            "Thinking stays one line until you open it.",
        ),
        (
            "appearance-busy-send-row",
            "send behavior while busy",
            "Enter and the Send button use this default while a response runs.",
            "Steer accepts text only.",
        ),
        (
            "sched-check-backs-row",
            "chat check-backs",
            "Turning this off cancels pending check-backs.",
            "checking a deploy in 20 minutes",
        ),
        (
            "settings-skills-global-row",
            "using skills globally",
            "Allow skills in chats, Bots, and scheduled tasks.",
            "Saved skills and individual choices are kept when turned off.",
        ),
        (
            "ssh-hosts-intro",
            "SSH hosts",
            "Reach a Mac over SSH.",
            "Requires Xcode, Node.js 22+, and npm on the remote Mac.",
        ),
    ] {
        // Only a Mac has simulators.
        if row == "ssh-hosts-intro" && !cfg!(target_os = "macos") {
            continue;
        }
        let entry = index.get(row).unwrap_or_else(|| panic!("{row} is listed")).clone();
        app.h.update(move |s, tx| reveal::reveal_row(s, &entry, tx));
        reads_the_rest(&mut app, topic, short, rest);
    }

    open_settings_section(&mut app, SettingsSection::Websearch);
    crate::open_settings_card(&mut app, aiden_feature_settings::web_search::view::ROUTING_TOGGLE_KEY);
    reads_the_rest(
        &mut app,
        "routing policy",
        "Choose whether searches fall back through your route or use one fixed provider.",
        "Fixed uses one provider and never falls back.",
    );
    reads_the_rest(
        &mut app,
        "ordered automatic route",
        "Destinations are tried in order on eligible fallback failures.",
        "Aiden never fans out.",
    );
}
