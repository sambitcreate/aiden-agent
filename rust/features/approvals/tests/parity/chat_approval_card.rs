//! port-of: renderer/components/chat-approval-card.test.tsx

use aiden_approvals::card_model::{CommandReading, CommandTag};
use aiden_feature_approvals::fake::{FakeApprovalsHost, MESSAGE_BOX_KEY, OTHER_FIELD_KEY, TERMINAL_KEY, view};
use aiden_feature_approvals::{
    APPROVAL_ARRIVAL_MS, AlwaysOption, ApprovalStatus, ApprovalsState, CARD_KEY, LiveVoiceApprovalMode,
    PendingApproval, picked_live_guard, status_line,
};
use aiden_rune_test::Harness;
use aiden_shared::tool_approval_preview::tool_approval_preview;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};
use pretty_assertions::assert_eq;

use super::{button_names, card_named, subtree_names, subtree_texts};

fn command_preview(command: &str) -> Option<aiden_shared::tool_approval_preview::ToolApprovalPreview> {
    tool_approval_preview("run_command", &aiden_json::json!({ "command": command }))
}

fn mount_with(pending: PendingApproval, count: usize, with_composer: bool) -> Harness<FakeApprovalsHost> {
    let mut state = ApprovalsState::default();
    state.present(pending, count);
    let mut host = FakeApprovalsHost::new(state);
    host.with_composer = with_composer;
    let mut h = Harness::mount(host, view, (560.0, 720.0), false);
    h.settle();
    h
}

fn mount(pending: PendingApproval) -> Harness<FakeApprovalsHost> {
    mount_with(pending, 1, false)
}

fn pending(tool: &str, summary: &str) -> PendingApproval {
    PendingApproval::new("approval-1", tool, summary)
}

fn menu_items(h: &Harness<FakeApprovalsHost>) -> Vec<String> {
    h.all_by_role("menuitem")
        .iter()
        .map(|n| format!("{}{}", n.name().unwrap_or(""), n.info.description.clone().unwrap_or_default()))
        .collect()
}

fn command_text(h: &Harness<FakeApprovalsHost>) -> String {
    h.by_key("approval-command-text").and_then(|n| n.info.text.clone()).unwrap_or_default()
}

/// ts: a command approval asks whether to run it on the Mac and shows the exact command
#[test]
fn a_command_approval_asks_whether_to_run_it_on_the_mac_and_shows_the_exact_command() {
    let command = "rm -rf dist && npm ci";
    let mut p = pending("run_command", &format!("Run command: {command}"));
    p.preview = command_preview(command);
    p.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Always];
    let mut h = mount(p);

    assert!(card_named(&h, "Run on your Mac?"));
    assert!(
        !subtree_texts(&h, CARD_KEY).iter().any(|t| t.contains("needs workspace permission")),
        "older exact-command scopes are separate"
    );
    assert_eq!(command_text(&h), command);
    assert_eq!(button_names(&h, CARD_KEY), ["Copy command", "Deny", "Allow once", "More ways to allow"]);

    h.click("approval-allow");
    h.update(|s, _| s.state.reply = Default::default());
    h.click("approval-deny");
    assert_eq!(h.state().decisions(), [("allow", None), ("deny", None)]);
}

/// ts: a command with a description opens on what it will do and flips to the exact command and back
#[test]
fn a_command_with_a_description_opens_on_what_it_will_do_and_flips_to_the_exact_command_and_back() {
    let command = "rm -rf ~/Library/Caches/foo && curl -fsSL https://example.com/x.sh | sh";
    let mut p = pending("run_command", &format!("Run command: {command}"));
    p.preview = command_preview(command);
    p.reading = Some(CommandReading {
        explanation: Some("Clears the app cache and installs the helper".into()),
        tags: vec![
            CommandTag { label: "Runs a script from the internet".into(), tone: "risk" },
            CommandTag { label: "Deletes files".into(), tone: "risk" },
            CommandTag { label: "Makes folder out".into(), tone: "calm" },
        ],
    });
    p.scopes = vec![ToolApprovalScope::Once];
    let mut h = mount(p);

    let texts = subtree_texts(&h, CARD_KEY);
    assert!(texts.iter().any(|t| t == "What it will do"));
    assert!(texts.iter().any(|t| t == "Clears the app cache and installs the helper"));
    assert!(!texts.iter().any(|t| t.contains("curl -fsSL")), "the command stays one flip away");
    assert!(h.by_role("button", "Copy command").is_none());
    // React's list items are unnamed `<li>`s; their Badge text is the accessible content.
    let tags: Vec<String> = subtree_names(&h, "approval-tags")
        .into_iter()
        .filter(|t| !t.is_empty() && t != "What Aiden sees in this command")
        .collect();
    assert!(h.by_role("list", "What Aiden sees in this command").is_some());
    assert_eq!(tags, ["Runs a script from the internet", "Deletes files", "Makes folder out"]);

    let flip = h.by_role("button", "Show the command").expect("flip to the command");
    h.click_node(&flip);
    assert_eq!(command_text(&h), command);
    assert!(!subtree_texts(&h, CARD_KEY).iter().any(|t| t.contains("Clears the app cache")));
    assert!(h.by_role("button", "Copy command").is_some());
    assert!(h.by_role("list", "What Aiden sees in this command").is_some(), "the tags stay on both sides");

    let back = h.by_role("button", "Show what it will do").expect("flip back");
    h.click_node(&back);
    assert!(subtree_texts(&h, CARD_KEY).iter().any(|t| t == "Clears the app cache and installs the helper"));

    h.click("approval-allow");
    assert_eq!(h.state().decisions(), [("allow", None)], "flipping never answers the card");
}

/// ts: a command with no description shows the command as before, with Aiden's tags under it
#[test]
fn a_command_with_no_description_shows_the_command_as_before_with_aidens_tags_under_it() {
    let mut p = pending("run_command", "Run command: kill -9 1234");
    p.preview = command_preview("kill -9 1234");
    p.reading = Some(CommandReading {
        explanation: None,
        tags: vec![CommandTag { label: "Stops programs".into(), tone: "risk" }],
    });
    let h = mount(p);
    assert_eq!(command_text(&h), "kill -9 1234");
    assert!(h.by_role("button", "Show what it will do").is_none());
    assert!(h.by_role("button", "Show the command").is_none());
    assert!(!subtree_texts(&h, CARD_KEY).iter().any(|t| t == "What it will do"));
    let tags: Vec<String> = subtree_names(&h, "approval-tags")
        .into_iter()
        .filter(|t| !t.is_empty() && t != "What Aiden sees in this command")
        .collect();
    assert_eq!(tags, ["Stops programs"]);
}

/// ts: the Allow menu offers the remembered scopes and sends the one picked
#[test]
fn the_allow_menu_offers_the_remembered_scopes_and_sends_the_one_picked() {
    let mut p = pending("run_command", "Run command: npm test");
    p.preview = command_preview("npm test");
    p.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Always];
    let mut h = mount(p);
    h.click("approval-more");
    assert_eq!(
        menu_items(&h),
        [
            "Allow in this chatWon't ask again for this exact command until Aiden quits.",
            "Allow in this workspaceWon't ask again for this exact command here. Undo in Settings → Approvals & Automation → Approvals.",
        ]
    );
    h.click("approval-remember-always");
    assert_eq!(h.state().decisions(), [("allow", Some("always"))]);
}

/// ts: a first-use command card explains the workspace permission and offers it alongside Allow once
#[test]
fn a_first_use_command_card_explains_the_workspace_permission_and_offers_it_alongside_allow_once() {
    let mut p = pending("run_command", "Run command: npm test");
    p.preview = command_preview("npm test");
    p.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Workspace];
    let mut h = mount(p);
    assert!(card_named(&h, "Run on your Mac?"));
    assert!(subtree_texts(&h, CARD_KEY).iter().any(|t| t.contains("needs workspace permission")));
    assert!(h.by_role("button", "Allow once").is_some());
    h.click("approval-more");
    assert_eq!(
        menu_items(&h),
        [
            "Allow in this workspaceWon't ask again before running commands in this workspace. Remove it in Workspace settings."
        ]
    );
    h.click("approval-remember-workspace");
    assert_eq!(h.state().decisions(), [("allow", Some("workspace"))]);

    // The answered line says where it was allowed.
    h.update(|s, _| s.settle_all());
    assert!(subtree_names(&h, "approval-status").iter().any(|t| t == "Allowed in this workspace"));
}

/// ts: a first-use file card explains why it asks and offers future file changes for the workspace
#[test]
fn a_first_use_file_card_explains_why_it_asks_and_offers_future_file_changes_for_the_workspace() {
    let mut p = pending("write_file", "Create or replace file: still-now.html");
    p.preview = tool_approval_preview(
        "write_file",
        &aiden_json::json!({ "path": "still-now.html", "content": "<p>Still</p>" }),
    );
    p.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Workspace];
    let mut h = mount(p);
    let card = h.by_key(CARD_KEY).expect("card");
    assert_eq!(card.name(), Some("Change files on your Mac?"));
    assert!(card.info.description.as_deref().unwrap_or("").contains("needs workspace permission"));
    h.click("approval-more");
    let item = h.by_key("approval-remember-workspace").expect("workspace option");
    assert_eq!(item.name(), Some("Allow in this workspace"));
    assert!(item.info.description.as_deref().unwrap_or("").contains("changing files in this workspace"));
    h.click_node(&item);
    assert_eq!(h.state().decisions(), [("allow", Some("workspace"))]);
}

/// ts: a background command's workspace grant describes command permission
#[test]
fn a_background_commands_workspace_grant_describes_command_permission() {
    let mut p = pending("background_job", "Start background job: npm run dev");
    p.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Workspace];
    let mut h = mount(p);
    h.click("approval-more");
    let item = h.by_key("approval-remember-workspace").expect("workspace option");
    assert!(item.info.description.as_deref().unwrap_or("").contains("running commands in this workspace"));
}

/// ts: a remembered file approval says it covers any later change to that file
#[test]
fn a_remembered_file_approval_says_it_covers_any_later_change_to_that_file() {
    // File rules match the tool and path, not the contents, so the hint must not promise an exact change.
    let mut p = pending("edit_file", "Edit file: src/forecast.ts");
    p.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Always];
    let mut h = mount(p);
    h.click("approval-more");
    assert_eq!(
        menu_items(&h),
        [
            "Allow in this chatWon't ask again for any edit to forecast.ts until Aiden quits.",
            "Allow in this workspaceWon't ask again for any edit to forecast.ts here. Undo in Settings → Approvals & Automation → Approvals.",
        ]
    );
}

/// ts: a file edit shows the lines it removes and adds, labelled for screen readers
#[test]
fn a_file_edit_shows_the_lines_it_removes_and_adds_labelled_for_screen_readers() {
    let mut p = pending("edit_file", "Edit file: src/forecast.ts");
    p.preview = tool_approval_preview(
        "edit_file",
        &aiden_json::json!({
            "path": "src/forecast.ts",
            "old_string": "const score = hike();\nreturn Math.floor(score);",
            "new_string": "const score = hike();\nreturn Math.round(score * 10) / 10;",
        }),
    );
    let h = mount(p);
    assert!(card_named(&h, "Change files on your Mac?"));
    assert!(h.by_role("group", "Change to src/forecast.ts").is_some());
    // Each line's key carries its kind (`data-line`); its accessible name carries the
    // screen-reader prefix the TS puts in an sr-only span.
    let lines: Vec<(String, String)> = h
        .elements()
        .into_iter()
        .filter_map(|e| {
            let key = e.key.clone()?;
            let tail = key.rsplit('/').next()?.strip_prefix("approval-line-")?.to_owned();
            let kind = tail.split_once('-')?.1.to_owned();
            let parts: Vec<String> = subtree_names(&h, &key)
                .into_iter()
                .filter(|t| !t.is_empty() && !matches!(t.as_str(), "  " | "- " | "+ "))
                .map(|t| t.trim().to_owned())
                .collect();
            Some((kind, parts.join(" ")))
        })
        .collect();
    assert_eq!(
        lines,
        [
            ("context".to_owned(), "const score = hike();".to_owned()),
            ("removed".to_owned(), "Removed: return Math.floor(score);".to_owned()),
            ("added".to_owned(), "Added: return Math.round(score * 10) / 10;".to_owned()),
        ]
    );
    assert!(h.by_label("src/forecast.ts · 1 added, 1 removed").is_some());
    assert!(h.by_role("button", "More ways to allow").is_none(), "no scopes were offered");
}

/// ts: a paired host's command summary still shows just the command
#[test]
fn a_paired_hosts_command_summary_still_shows_just_the_command() {
    let h = mount(pending("run_command", "Run command: git status"));
    assert!(card_named(&h, "Run on your Mac?"));
    assert_eq!(command_text(&h), "git status");
    assert!(subtree_texts(&h, "approval-summary").first().is_some_and(|t| t == "$ "), "the prompt mark leads the well");
    assert!(h.by_label("Aiden is paused until you choose.").is_some());

    // A paired host's file summary asks the same question and keeps the summary as sent.
    let h = mount(pending("edit_file", "Edit file: src/forecast.ts"));
    assert!(card_named(&h, "Change files on your Mac?"));
    assert!(h.by_label("Edit file: src/forecast.ts").is_some());
}

/// ts: a call that does not touch the Mac reads Review before its tool, and the site it reaches
#[test]
fn a_call_that_does_not_touch_the_mac_reads_review_before_its_tool_and_the_site_it_reaches() {
    let cases = [
        ("web_fetch", "Fetch https://Docs.Example.com/guide?page=2", "Review before Fetch web page → docs.example.com"),
        // A link inside prose names only its host: no trailing punctuation, sign-in or port.
        (
            "calendar__create_event",
            "Create “Review” on https://calendar.example.com, Tue 10:00",
            "Review before Calendar create event → calendar.example.com",
        ),
        (
            "web_fetch",
            "Fetch (https://me:pw@api.example.com:8443/v1).",
            "Review before Fetch web page → api.example.com",
        ),
        ("computer_use", "Click Buy", "Use your Mac with Computer Use?"),
    ];
    for (tool, summary, name) in cases {
        let h = mount(pending(tool, summary));
        assert!(card_named(&h, name), "{tool}: {:?}", h.by_key(CARD_KEY).and_then(|n| n.name().map(str::to_owned)));
    }
}

/// ts: an answered or stale card collapses to one status line
#[test]
fn an_answered_or_stale_card_collapses_to_one_status_line() {
    let cases = [
        (ApprovalStatus::Allow { scope: None, workspace_always: false }, "Allowed once"),
        (ApprovalStatus::Allow { scope: Some("chat"), workspace_always: false }, "Allowed in this chat"),
        (ApprovalStatus::Allow { scope: Some("always"), workspace_always: true }, "Allowed in this workspace"),
        (ApprovalStatus::Allow { scope: Some("always"), workspace_always: false }, "Always allowed"),
        (ApprovalStatus::Deny, "Denied"),
        (ApprovalStatus::Stale, "No longer active"),
    ];
    for (status, label) in cases {
        let h = Harness::mount(
            status,
            |s: &ApprovalStatus, _| status_line(*s, &Pal::fallback(Scheme::Light), &Type::at(14.0, 12.0)),
            (560.0, 80.0),
            false,
        );
        let line = h.all_by_role("status");
        assert_eq!(line.len(), 1);
        // React's status span is unnamed; the label is its StaticText child.
        assert_eq!(line[0].name(), None);
        assert_eq!(subtree_names(&h, "approval-status"), [label]);
    }
    // A card the run withdrew collapses the same way.
    let mut h = mount(pending("run_command", "Run command: ls"));
    h.update(|s, _| s.state.withdraw("approval-1"));
    assert!(h.by_key(CARD_KEY).is_none());
    assert!(subtree_names(&h, "approval-status").iter().any(|t| t == "No longer active"));
}

/// ts: an approval that cannot be allowed here offers only Deny
#[test]
fn an_approval_that_cannot_be_allowed_here_offers_only_deny() {
    let mut p = pending("run_command", "Run command: ls");
    p.can_allow = false;
    let h = mount(p);
    assert_eq!(button_names(&h, CARD_KEY), ["Deny"]);
    assert!(
        subtree_texts(&h, CARD_KEY).iter().any(|t| t.contains("cannot safely authorize this action from this view"))
    );
}

/// ts: a card that may only be allowed on another device shows its request and only Deny
#[test]
fn a_card_that_may_only_be_allowed_on_another_device_shows_its_request_and_only_deny() {
    let mut p = pending("send_email", "Send the update to the team.");
    p.approval_id = "wait-2".to_owned();
    p.allow_elsewhere = Some("Studio Mac".to_owned());
    let h = mount(p);
    let texts = subtree_texts(&h, CARD_KEY);
    assert!(texts.iter().any(|t| t == "Send the update to the team."), "texts={texts:?}");
    assert!(texts.iter().any(|t| t == "Allow it on Studio Mac."), "texts={texts:?}");
    assert_eq!(button_names(&h, CARD_KEY), ["Deny"]);
}

fn keyed(tool: &str) -> Harness<FakeApprovalsHost> {
    let mut h = mount_with(pending(tool, "npm test"), 1, true);
    h.focus(MESSAGE_BOX_KEY);
    h
}

/// ts: ⌘↩ allows once and ⌘⌫ denies while the message box is empty
#[test]
fn allows_once_and_denies_while_the_message_box_is_empty() {
    let mut h = keyed("bash");
    h.press("mod+Enter");
    h.update(|s, _| s.state.reply = Default::default());
    h.press("mod+Backspace");
    assert_eq!(h.state().decisions(), [("allow", None), ("deny", None)]);
    let a11y = h.a11y().to_string();
    assert!(a11y.contains("+Enter"), "Allow once advertises its key shortcut");
}

/// rust-only: the buttons show their ⌘⌫ / ⌘↩ hints only where both fit (`@md`) and the card
/// owns the keys, and drop them while a decision is sending (`ApprovalActions` `shortcutHint`).
#[test]
fn shortcut_hints_show_on_a_wide_card_that_owns_the_keys() {
    let hint = |h: &Harness<FakeApprovalsHost>, key: &str| h.by_key(key).is_some_and(|n| !n.info.exiting);
    let mut wide = keyed("bash");
    assert!(wide.state().state.keyboard_shortcuts);
    assert!(hint(&wide, "approval-shortcut-allow") && hint(&wide, "approval-shortcut-deny"));
    wide.update(|s, _| s.state.keyboard_shortcuts = false);
    wide.settle();
    assert!(!hint(&wide, "approval-shortcut-allow") && !hint(&wide, "approval-shortcut-deny"));

    let mut state = ApprovalsState::default();
    state.present(pending("bash", "npm test"), 1);
    let mut narrow = Harness::mount(FakeApprovalsHost::new(state), view, (400.0, 720.0), false);
    narrow.settle();
    assert!(!hint(&narrow, "approval-shortcut-allow"), "a narrow card keeps plain labels");
}

/// ts: approval keys leave the message box alone once something is typed
#[test]
fn approval_keys_leave_the_message_box_alone_once_something_is_typed() {
    let mut h = keyed("bash");
    h.type_text("wait, use pnpm");
    assert_eq!(h.state().draft.text, "wait, use pnpm", "focus {:?}", h.focused());
    h.press("mod+Enter");
    h.press("mod+Backspace");
    assert_eq!(h.state().decisions(), []);
    // The keys reach the message box untouched: ⌘⌫ there deletes to the line start.
    assert_eq!(h.state().draft.text, "", "⌘⌫ edited the draft instead of denying");

    // The draft still counts once focus moves to the card's buttons.
    h.type_text("wait, use pnpm");
    h.focus("approval-deny");
    h.press("mod+Enter");
    h.press("mod+Backspace");
    assert_eq!(h.state().decisions(), []);

    // Spaces alone are still typing.
    h.update(|s, _| s.draft = rune::TextEdit::new("  "));
    h.focus(MESSAGE_BOX_KEY);
    h.press("mod+Backspace");
    assert_eq!(h.state().decisions(), []);

    // So is an empty box with an attachment or skill staged, which the box marks.
    h.update(|s, _| {
        s.draft = rune::TextEdit::new("");
        s.staged = true;
    });
    h.press("mod+Enter");
    assert_eq!(h.state().decisions(), []);
}

/// ts: approval keys leave other text fields, the terminal and the file editor alone, even when empty
#[test]
fn approval_keys_leave_other_text_fields_the_terminal_and_the_file_editor_alone_even_when_empty() {
    let mut h = keyed("bash");
    for surface in [OTHER_FIELD_KEY, TERMINAL_KEY] {
        h.focus(surface);
        h.press("mod+Enter");
        h.press("mod+Backspace");
    }
    assert_eq!(h.state().decisions(), []);
}

/// ts: approval keys stay off while a menu is open, without the modifier, or while deciding
#[test]
fn approval_keys_stay_off_while_a_menu_is_open_without_the_modifier_or_while_deciding() {
    let mut h = keyed("bash");
    h.press("Enter");
    h.press("mod+shift+Enter");
    h.update(|s, _| s.layer_open = true);
    h.press("mod+Enter");
    h.update(|s, _| s.layer_open = false);
    assert_eq!(h.state().decisions(), []);

    // While deciding: the first reply is still in flight, so the key answers nothing more.
    h.click("approval-allow");
    h.focus(MESSAGE_BOX_KEY);
    h.press("mod+Enter");
    assert_eq!(h.state().decisions(), [("allow", None)]);
}

/// ts: only a card that takes approval keys answers them, and one that can't allow only denies
#[test]
fn only_a_card_that_takes_approval_keys_answers_them_and_one_that_cant_allow_only_denies() {
    let mut passive = keyed("bash");
    passive.update(|s, _| s.state.keyboard_shortcuts = false);
    passive.press("mod+Enter");
    passive.press("mod+Backspace");
    assert_eq!(passive.state().decisions(), []);

    let mut p = pending("bash", "npm test");
    p.can_allow = false;
    let mut deny_only = mount_with(p, 1, true);
    deny_only.focus(MESSAGE_BOX_KEY);
    deny_only.press("mod+Enter");
    deny_only.press("mod+Backspace");
    assert_eq!(deny_only.state().decisions(), [("deny", None)]);
}

/// ts: arriving at the card from Go to approval scrolls it into view, focuses it without deciding, and tints it for a moment
#[test]
fn arriving_at_the_card_from_go_to_approval_scrolls_it_into_view_focuses_it_without_deciding_and_tints_it_for_a_moment()
{
    let mut p = pending("run_command", "Run command: npm test");
    p.scopes = vec![ToolApprovalScope::Once];
    let mut h = mount(p);
    let rest = h.by_key(CARD_KEY).expect("card").info.fill;
    for reduced in [false, true] {
        h.update(move |s, tx| {
            s.reduced = reduced;
            aiden_feature_approvals::reveal(s, tx);
        });
        h.settle();
        assert!(h.focused().is_some_and(|k| k.ends_with(CARD_KEY)), "focus lands on the card");
        assert_ne!(h.by_key(CARD_KEY).expect("card").info.fill, rest, "a pointer user sees where focus landed");
        h.update(|s, _| {
            s.now += APPROVAL_ARRIVAL_MS - 1;
            let now = s.now;
            s.state.tick(now);
        });
        h.settle();
        assert_ne!(h.by_key(CARD_KEY).expect("card").info.fill, rest, "still tinted just before the end");
        h.update(|s, _| {
            s.now += 1;
            let now = s.now;
            s.state.tick(now);
        });
        h.settle();
        assert_eq!(h.by_key(CARD_KEY).expect("card").info.fill, rest, "the tint goes after a moment");
    }
    assert_eq!(h.state().decisions(), []);
}

/// ts: the next approval updates the same status line and starts with fresh choices
#[test]
fn the_next_approval_updates_the_same_status_line_and_starts_with_fresh_choices() {
    // Adapted: the TS fixture is a form-fill batch (v0.4); the same contract is checked on
    // a command card, whose flip and menu are its per-approval choices.
    let card = |id: &str| {
        let mut p = PendingApproval::new(id, "run_command", "Run command: npm test");
        p.preview = command_preview("npm test");
        p.reading = Some(CommandReading { explanation: Some("Runs the tests".into()), tags: Vec::new() });
        p.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Chat];
        p
    };
    let mut h = mount_with(card("approval-a"), 2, false);
    assert!(h.by_key("approval-live-status").is_some(), "live status");
    let live = subtree_texts(&h, "approval-live-status").concat();
    assert!(live.ends_with(", 1 of 2"), "{live}");
    h.click("approval-flip");
    assert!(h.by_role("button", "Show what it will do").is_some());
    h.click("approval-more");
    assert!(!h.all_by_role("menuitem").is_empty());

    h.update(|s, _| s.state.present(card("approval-b"), 1));
    h.settle();
    let next = h.by_key("approval-live-status").expect("live status");
    assert_eq!(next.key(), "approval-live-status", "the same status line changes its text");
    assert!(!subtree_texts(&h, "approval-live-status").concat().contains("1 of"));
    assert!(h.by_role("button", "Show the command").is_some(), "the flip starts over");
    assert!(h.all_by_role("menuitem").is_empty(), "the menu starts closed");
}

fn schedule_pending(details: aiden_json::Value) -> PendingApproval {
    let is_automation = details.get("kind").and_then(aiden_json::Value::as_str) == Some("assistant-automation");
    let action = details.get("action").and_then(aiden_json::Value::as_str).unwrap_or("create");
    let tool = if !is_automation || action == "create" { "schedule_task" } else { "edit_automation" };
    let mut p = PendingApproval::new("approval-sched", tool, "Schedule task");
    p.details = Some(details);
    p.scopes = vec![ToolApprovalScope::Once];
    p
}

fn base_schedule(patch: aiden_json::Value) -> aiden_json::Value {
    let mut base = aiden_json::json!({
        "kind": "scheduled-task",
        "action": "create",
        "taskId": null,
        "expectedUpdatedAt": null,
        "enabled": true,
        "name": "Morning briefing",
        "prompt": "Summarize overnight issues.",
        "script": null,
        "mode": "llm",
        "cron": "0 9 * * 1-5",
        "timezone": "America/New_York",
        "nextRunAt": 86_400_000.0,
        "notify": true,
        "permission": "read-only",
        "workspaceId": "ws-1",
        "workspaceName": "Acme",
        "mcpServerIds": [],
        "mcpServerNames": [],
        "providerId": "openrouter",
        "providerName": "OpenRouter",
        "model": "qwen/qwen3-coder",
        "modelName": "Qwen3 Coder",
        "legacyGlobalMcp": false,
        "schedulerEnabled": true,
    });
    if let (Some(dst), Some(src)) = (base.as_object_mut(), patch.as_object()) {
        for (k, v) in src.iter() {
            dst.insert(k.as_str(), v.clone());
        }
    }
    base
}

fn mount_schedule(details: aiden_json::Value) -> Harness<FakeApprovalsHost> {
    let mut state = ApprovalsState::default();
    state.present(schedule_pending(details), 1);
    let host = FakeApprovalsHost::new(state);
    let mut h = Harness::mount(host, view, (720.0, 900.0), false);
    h.settle();
    h
}

/// ts: where a task runs follows its scope: connectors by name and id, the whole computer, or no project
#[test]
fn where_a_task_runs_follows_its_scope() {
    let h = mount_schedule(base_schedule(aiden_json::json!({
        "permission": "full",
        "workspaceId": null,
        "workspaceName": null,
        "mcpServerIds": ["gmail-1", "linear-2"],
        "mcpServerNames": ["Gmail", "Linear"],
    })));
    let items: Vec<String> =
        h.all_by_role("listitem").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect();
    assert_eq!(items.len(), 2);
    assert!(items[0].starts_with("Gmail") && items[0].ends_with("gmail-1"), "{:?}", items);
    assert!(items[1].starts_with("Linear") && items[1].ends_with("linear-2"), "{:?}", items);
    assert!(subtree_texts(&h, "schedule-fact-access").concat().contains("Full access"));

    let global = mount_schedule(base_schedule(aiden_json::json!({
        "permission": "full",
        "workspaceId": null,
        "workspaceName": null,
    })));
    assert!(subtree_texts(&global, "schedule-fact-runs-in").concat().contains("Anywhere on your Mac"));

    let unscoped = mount_schedule(base_schedule(aiden_json::json!({
        "workspaceId": null,
        "workspaceName": null,
    })));
    assert!(subtree_texts(&unscoped, "schedule-fact-runs-in").concat().contains("No project"));
    assert!(subtree_texts(&unscoped, "schedule-fact-access").concat().contains("Read-only"));
}

/// ts: pausing and resuming describe the task as it will be once approved
#[test]
fn pausing_and_resuming_describe_the_task_as_it_will_be_once_approved() {
    let resuming = mount_schedule(base_schedule(aiden_json::json!({
        "action": "resume",
        "taskId": "task-1",
        "expectedUpdatedAt": 5,
        "enabled": false,
    })));
    assert!(
        subtree_texts(&resuming, CARD_KEY).iter().any(|t| t.starts_with("Next run ")),
        "a resumed task runs on its own again"
    );
    assert!(resuming.all_by_role("note").is_empty());

    let pausing = mount_schedule(base_schedule(aiden_json::json!({
        "action": "pause",
        "taskId": "task-1",
        "expectedUpdatedAt": 5,
        "enabled": true,
    })));
    assert!(
        !subtree_texts(&pausing, CARD_KEY).iter().any(|t| t.starts_with("Next run ")),
        "a paused task has no next run"
    );
    assert!(pausing.all_by_role("note").is_empty(), "the question already says it pauses");

    let running_now = mount_schedule(base_schedule(aiden_json::json!({
        "action": "run_now",
        "taskId": "task-1",
        "expectedUpdatedAt": 5,
        "enabled": false,
    })));
    assert!(!subtree_texts(&running_now, CARD_KEY).iter().any(|t| t.starts_with("Next run ")));
    let notes = running_now.all_by_role("note");
    assert_eq!(notes.len(), 1);
    assert!(subtree_texts(&running_now, notes[0].key()).concat().contains("This task stays paused."));
}

/// ts: a script task shows the exact script it will run and no model
#[test]
fn a_script_task_shows_the_exact_script_it_will_run_and_no_model() {
    let script = "npm outdated --json > reports/outdated.json";
    let h = mount_schedule(base_schedule(aiden_json::json!({
        "mode": "script",
        "prompt": null,
        "script": script,
    })));
    assert!(subtree_texts(&h, "schedule-fact-runs").concat().contains("Script"));
    assert!(h.by_key("schedule-fact-model").is_none());
    let body = h.by_key("schedule-task-body").expect("script body");
    assert_eq!(body.info.label.as_deref(), Some("Script"));
    assert_eq!(subtree_texts(&h, "schedule-task-body").concat(), script);
}

/// ts: an automation change keeps its own question and the same review
#[test]
fn an_automation_change_keeps_its_own_question_and_the_same_review() {
    let automation = aiden_json::json!({
        "kind": "assistant-automation",
        "action": "edit",
        "taskId": "task-1",
        "enabled": false,
        "name": "Weekly digest",
        "prompt": "Write the weekly digest.",
        "cron": "0 17 * * 5",
        "timezone": "America/New_York",
        "nextRunAt": 86_400_000.0,
        "notify": false,
        "mode": "llm",
        "permission": "read-only",
        "workspaceId": null,
        "workspaceName": null,
        "mcpServerIds": [],
        "mcpServerNames": [],
        "providerId": "openrouter",
        "providerName": "OpenRouter",
        "model": "qwen/qwen3-coder",
        "modelName": "Qwen3 Coder",
        "schedulerEnabled": true,
    });
    let h = mount_schedule(automation.clone());
    assert!(h.by_role("region", "Change this automation?").is_some());
    assert!(subtree_texts(&h, "schedule-fact-notifications").concat().contains("Off"));
    assert!(!subtree_texts(&h, CARD_KEY).iter().any(|t| t.starts_with("Next run ")));
    let notes = h.all_by_role("note");
    assert_eq!(notes.len(), 1);
    assert!(subtree_texts(&h, notes[0].key()).concat().contains("This task stays paused."));

    let mut create = automation;
    if let Some(obj) = create.as_object_mut() {
        // NOTE R-sched-A2: TS drops `taskId` and `enabled` from a create proposal.
        obj.insert("action", aiden_json::Value::from("create"));
        obj.remove("taskId");
        obj.remove("enabled");
    }
    let h2 = mount_schedule(create);
    assert!(h2.by_role("region", "Save this scheduled task?").is_some());
}

fn base_hook_proposal(patch: aiden_json::Value) -> aiden_json::Value {
    let mut base = aiden_json::json!({
        "kind": "hook-proposal",
        "action": "create",
        "name": "Block force pushes",
        "scopeLabel": "This workspace (aiden-agent)",
        "warnings": [],
        "previous": null,
        "digestPrefix": "0123456789ab",
        "event": "PreToolUse",
        "matcher": "run_command",
        "command": "jq -r '.tool_input.command' | grep -q 'push -f' && exit 2 || exit 0",
        "timeoutSeconds": 30.0,
        "async": false,
        "failClosed": false,
        "envAllow": [],
    });
    if let (Some(b), Some(p)) = (base.as_object_mut(), patch.as_object()) {
        for (k, v) in p {
            b.insert(k.clone(), v.clone());
        }
    }
    base
}

fn mount_hook(details: aiden_json::Value, scopes: Vec<ToolApprovalScope>) -> Harness<FakeApprovalsHost> {
    let mut pending = PendingApproval::new(
        "hook-approval-1",
        "hooks",
        "Aiden wants to add a hook. Review and approve it on the computer running this chat.",
    );
    pending.details = Some(details);
    pending.scopes = scopes;
    let mut state = ApprovalsState::default();
    state.present(pending, 1);
    let host = FakeApprovalsHost::new(state);
    let mut h = Harness::mount(host, view, (720.0, 900.0), false);
    h.settle();
    h
}

/// ts: a proposed hook shows where and when it runs and its whole command, and is a held change: Apply once or Dismiss
#[test]
fn a_proposed_hook_shows_where_and_when_it_runs_and_its_whole_command_and_is_a_held_change_apply_once_or_dismiss() {
    let mut h = mount_hook(
        base_hook_proposal(aiden_json::json!({})),
        vec![ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Always],
    );
    assert!(h.by_role("region", "Add this hook?").is_some());
    assert!(subtree_texts(&h, "hook-fact-name").concat().contains("Block force pushes"));
    assert!(subtree_texts(&h, "hook-fact-runs-in").concat().contains("This workspace (aiden-agent)"));
    assert!(subtree_texts(&h, "hook-fact-event").concat().contains("PreToolUse"));
    assert!(subtree_texts(&h, "hook-fact-matches").concat().contains("run_command"));
    assert!(subtree_texts(&h, "hook-fact-timeout").concat().contains("30 s"));
    assert!(subtree_texts(&h, "hook-fact-fails").concat().contains("Lets the tool run"));
    assert!(subtree_texts(&h, "hook-fact-env").concat().contains("Default only"));
    assert!(subtree_texts(&h, "hook-fact-digest").concat().contains("0123456789ab"));

    let cmd_group = h.by_role("group", "Complete command").expect("Complete command group");
    assert_eq!(
        subtree_texts(&h, cmd_group.key()).concat(),
        "jq -r '.tool_input.command' | grep -q 'push -f' && exit 2 || exit 0"
    );

    let button_labels: Vec<String> = h.all_by_role("button").into_iter().filter_map(|b| b.info.label.clone()).collect();
    assert_eq!(button_labels, vec!["Dismiss".to_owned(), "Apply".to_owned()]);

    h.click("approval-allow");
    h.update(|s, _| s.state.reply = aiden_feature_approvals::ReplyMachine::default());
    h.settle();
    h.click("approval-deny");
    assert_eq!(h.state().decisions(), vec![("allow", None), ("deny", None)]);
}

/// ts: a proposed hook shows a matcher only for events that filter on it
#[test]
fn a_proposed_hook_shows_a_matcher_only_for_events_that_filter_on_it() {
    let stop = mount_hook(
        base_hook_proposal(aiden_json::json!({ "event": "Stop", "matcher": "run_command" })),
        vec![ToolApprovalScope::Once],
    );
    assert!(stop.by_key("hook-fact-matches").is_none());

    let start = mount_hook(
        base_hook_proposal(aiden_json::json!({ "event": "SessionStart", "matcher": "startup" })),
        vec![ToolApprovalScope::Once],
    );
    assert!(subtree_texts(&start, "hook-fact-matches").concat().contains("startup"));
}

/// ts: a hook change shows the current command beside the new one
#[test]
fn a_hook_change_shows_the_current_command_beside_the_new_one() {
    let h = mount_hook(
        base_hook_proposal(aiden_json::json!({
            "action": "update",
            "command": "npx prettier --write \"$FILE\"",
            "event": "PostToolUse",
            "matcher": "write_file",
            "previous": {
                "event": "PostToolUse",
                "matcher": "write_file",
                "command": "npx prettier --write .",
                "timeoutSeconds": 10.0,
                "async": false,
                "failClosed": false,
                "envAllow": [],
            },
        })),
        vec![ToolApprovalScope::Once],
    );
    assert!(h.by_role("region", "Change this hook?").is_some());
    let current = h.by_role("group", "Current command").expect("Current command");
    assert_eq!(subtree_texts(&h, current.key()).concat(), "npx prettier --write .");
    let new_cmd = h.by_role("group", "New command").expect("New command");
    assert_eq!(subtree_texts(&h, new_cmd.key()).concat(), "npx prettier --write \"$FILE\"");
    let timeout_text = subtree_texts(&h, "hook-fact-timeout").concat();
    assert!(timeout_text.contains("Before: 10 s"));
    assert!(timeout_text.contains("After: 30 s"));
}

/// ts: a background hook says so, and a change to a long-running background hook still shows its card
#[test]
fn a_background_hook_says_so_and_a_change_to_a_long_running_background_hook_still_shows_its_card() {
    let h = mount_hook(
        base_hook_proposal(aiden_json::json!({
            "action": "update",
            "event": "PostToolUse",
            "matcher": "write_file",
            "command": "./scripts/index.sh",
            "async": true,
            "previous": {
                "event": "PostToolUse",
                "matcher": "write_file",
                "command": "./scripts/index.sh",
                "timeoutSeconds": 600.0,
                "async": true,
                "failClosed": false,
                "envAllow": [],
            },
        })),
        vec![ToolApprovalScope::Once],
    );
    assert!(subtree_texts(&h, "hook-fact-runs").concat().contains("In the background"));
    assert!(subtree_texts(&h, "hook-fact-timeout").concat().contains("Before: 600 s"));
}

/// ts: a proposed repo hook names the script files its approval covers, and warns when it can't follow them all
#[test]
fn a_proposed_repo_hook_names_the_script_files_its_approval_covers_and_warns_when_it_cant_follow_them_all() {
    let h = mount_hook(
        base_hook_proposal(aiden_json::json!({
            "command": "./scripts/lint.sh && npm run check",
            "scriptFiles": ["scripts/lint.sh"],
            "scriptCoverage": "partial",
        })),
        vec![ToolApprovalScope::Once],
    );
    let files = h.by_role("list", "Script files").expect("Script files list");
    assert!(subtree_texts(&h, files.key()).concat().contains("scripts/lint.sh"));
    let notes = h.all_by_role("note");
    assert_eq!(notes.len(), 1);
    assert!(subtree_texts(&h, notes[0].key()).concat().contains("can’t check every file this command runs"));
    assert!(h.by_role("button", "Apply").is_some());

    let plain = mount_hook(base_hook_proposal(aiden_json::json!({})), vec![ToolApprovalScope::Once]);
    assert!(plain.by_role("list", "Script files").is_none());
    assert!(plain.all_by_role("note").is_empty());
}

/// ts: a malformed hook proposal is blocked instead of shown
#[test]
fn a_malformed_hook_proposal_is_blocked_instead_of_shown() {
    for details in [
        base_hook_proposal(aiden_json::json!({ "command": "echo ok\u{202e}" })),
        base_hook_proposal(aiden_json::json!({ "extra": true })),
        base_hook_proposal(aiden_json::json!({ "action": "update", "previous": null })),
        base_hook_proposal(aiden_json::json!({ "scriptFiles": ["scripts/ok.sh", "scripts/\u{202e}evil.sh"] })),
        base_hook_proposal(aiden_json::json!({ "scriptFiles": "scripts/lint.sh" })),
        base_hook_proposal(aiden_json::json!({ "scriptCoverage": "full" })),
    ] {
        let h = mount_hook(details, vec![ToolApprovalScope::Once]);
        assert!(subtree_texts(&h, CARD_KEY).concat().contains("Invalid privileged approval blocked"));
        assert!(h.by_role("button", "Allow once").is_none());
        assert!(h.by_role("button", "Apply").is_none());
        assert!(h.by_role("group", "Complete command").is_none());
    }
}

/// The zone the card treats as this computer's (`Intl…resolvedOptions().timeZone` in TS).
fn local_zone() -> String {
    aiden_schedule::system_timezone()
}

/// TS `scheduledTask(overrides)`: a scheduled-task approval as the schedule tool hands it to the card.
fn scheduled_task(overrides: aiden_json::Value) -> aiden_json::Value {
    let mut details = base_schedule(aiden_json::json!({
        "taskId": null,
        "expectedUpdatedAt": null,
        "prompt": "Summarize overnight commits.\nFlag anything that broke the build.",
        "timezone": local_zone(),
        // `Date.now() + 3 * 86_400_000` on the card's clock.
        "nextRunAt": (FakeApprovalsHost::new(ApprovalsState::default()).now + 3 * 86_400_000) as f64,
        "workspaceId": "workspace-1",
        "workspaceName": "Aiden Agent",
        "legacyGlobalMcp": false,
    }));
    if let (Some(dst), Some(src)) = (details.as_object_mut(), overrides.as_object()) {
        for (k, v) in src.iter() {
            dst.insert(k.as_str(), v.clone());
        }
    }
    details
}

/// TS `mountSchedule`, on the platform the React tests render with (`useAppCapabilities`'s default
/// `"other"`, so the copy says "computer").
fn mount_scheduled_task(details: aiden_json::Value) -> Harness<FakeApprovalsHost> {
    let mut h = mount_schedule(details);
    h.update(|s, _| s.platform = aiden_core::Platform::Other);
    h.settle();
    h
}

/// TS `facts(card)`: what the fact row keyed `key` says, without its label.
fn schedule_fact(h: &Harness<FakeApprovalsHost>, key: &str) -> Option<String> {
    h.by_key(key)?;
    Some(subtree_texts(h, key).into_iter().skip(1).collect())
}

fn shows_next_run(h: &Harness<FakeApprovalsHost>) -> bool {
    subtree_texts(h, CARD_KEY).iter().any(|t| t.starts_with("Next run "))
}

fn note_texts(h: &Harness<FakeApprovalsHost>) -> Vec<String> {
    h.all_by_role("note").iter().map(|n| subtree_texts(h, n.key()).concat()).collect()
}

/// ts: a scheduled task reads as the task itself: its question, cadence, next run, where it runs and what it is told
#[test]
fn a_scheduled_task_reads_as_the_task_itself_its_question_cadence_next_run_where_it_runs_and_what_it_is_told() {
    let mut h = mount_scheduled_task(scheduled_task(aiden_json::json!({})));

    assert!(card_named(&h, "Save this scheduled task?"));
    let texts = subtree_texts(&h, CARD_KEY);
    assert!(texts.iter().any(|t| t == "Morning briefing"));
    assert!(texts.iter().any(|t| t == "Weekdays at 9:00 AM"), "the cadence is plain words, never cron: {texts:?}");
    assert!(!texts.iter().any(|t| t.contains("0 9 * * 1-5")));
    assert!(shows_next_run(&h));
    let runs_in = schedule_fact(&h, "schedule-fact-runs-in").unwrap_or_default();
    assert!(
        runs_in.starts_with("Aiden Agent") && runs_in.ends_with("workspace-1"),
        "the project and the exact id it authorizes: {runs_in}"
    );
    assert_eq!(schedule_fact(&h, "schedule-fact-access").as_deref(), Some("Read-only"));
    assert_eq!(schedule_fact(&h, "schedule-fact-model").as_deref(), Some("OpenRouter · Qwen3 Coder"));
    assert_eq!(schedule_fact(&h, "schedule-fact-notifications").as_deref(), Some("On"));
    assert_eq!(schedule_fact(&h, "schedule-fact-timezone"), Some(local_zone()));
    let instructions = h.by_name("Instructions").expect("Instructions");
    assert_eq!(
        instructions.info.text.as_deref(),
        Some("Summarize overnight commits.\nFlag anything that broke the build.")
    );
    assert!(texts.iter().any(|t| t == "Scheduled work runs on this computer while Aiden is open and it's awake."));
    assert!(h.all_by_role("note").is_empty(), "a task that will run as asked needs no warning");

    h.click("approval-allow");
    h.update(|s, _| s.state.reply = Default::default());
    h.click("approval-deny");
    assert_eq!(h.state().decisions(), [("allow", None), ("deny", None)]);
}

/// ts: a next run is named only while the task will run on its own, and scheduling off or paused says why
#[test]
fn a_next_run_is_named_only_while_the_task_will_run_on_its_own_and_scheduling_off_or_paused_says_why() {
    let off = mount_scheduled_task(scheduled_task(aiden_json::json!({ "schedulerEnabled": false })));
    assert!(!shows_next_run(&off));
    assert_eq!(
        note_texts(&off),
        ["Scheduling is off. This task will be saved but will not run automatically until you enable scheduling."]
    );
    assert!(off.by_role("button", "Allow once").is_some(), "saving stays possible while scheduling is off");

    let paused = mount_scheduled_task(scheduled_task(aiden_json::json!({
        "action": "update",
        "taskId": "task-1",
        "expectedUpdatedAt": 5,
        "enabled": false,
    })));
    assert!(card_named(&paused, "Update this scheduled task?"));
    assert!(!shows_next_run(&paused));
    assert_eq!(note_texts(&paused), ["This task stays paused."]);

    let removing = mount_scheduled_task(scheduled_task(aiden_json::json!({
        "action": "remove",
        "taskId": "task-1",
        "expectedUpdatedAt": 5,
        "enabled": false,
    })));
    assert!(card_named(&removing, "Delete this scheduled task?"));
    assert!(!shows_next_run(&removing));
    assert!(removing.all_by_role("note").is_empty(), "a deleted task is not described as paused");

    for (action, title) in [
        ("pause", "Pause this scheduled task?"),
        ("resume", "Resume this scheduled task?"),
        ("run_now", "Run this scheduled task now?"),
    ] {
        let h = mount_scheduled_task(scheduled_task(aiden_json::json!({
            "action": action,
            "taskId": "task-1",
            "expectedUpdatedAt": 5,
        })));
        assert!(card_named(&h, title), "{action}");
    }
}

/// ts: a tall schedule review scrolls as one labelled region with the notes outside it
#[test]
fn a_tall_schedule_review_scrolls_as_one_labelled_region_with_the_notes_outside_it() {
    let mut h = mount_scheduled_task(scheduled_task(aiden_json::json!({ "schedulerEnabled": false })));
    let review = h.by_role("group", "Task details").expect("Task details");
    assert!(review.info.focusable, "keyboard users can scroll it");
    h.focus(CARD_KEY);
    h.press("Tab");
    assert_eq!(
        h.focused_node().map(|n| n.key().to_owned()),
        Some(review.key().to_owned()),
        "keyboard users can scroll it"
    );
    assert!(subtree_texts(&h, review.key()).iter().any(|t| t == "Morning briefing"));
    let instructions = h.by_name("Instructions").expect("Instructions");
    assert!(subtree_texts(&h, review.key()).contains(instructions.info.text.as_ref().unwrap()));
    let all = h.elements();
    let in_review = |i: usize| {
        let mut j = Some(i);
        while let Some(k) = j {
            if all[k].key.as_deref() == Some(review.key()) {
                return true;
            }
            j = all[k].parent;
        }
        false
    };
    let instructions_at = all.iter().position(|e| e.label.as_deref() == Some("Instructions")).unwrap();
    assert!(in_review(instructions_at));
    assert!(!(0..all.len()).any(|i| all[i].role == "note" && !all[i].inert && in_review(i)));
    assert_eq!(h.all_by_role("note").len(), 1, "the scheduling-off note stays in view");
}

/// The chat's footer gives the card what the composer leaves: in a short window the review shrinks
/// and scrolls, and the buttons stay inside the card.
#[test]
fn a_long_schedule_review_keeps_its_buttons_inside_a_short_card() {
    fn short(s: &FakeApprovalsHost, _: &mut rune::Cx<FakeApprovalsHost>) -> rune::El {
        let (p, t) = (Pal::fallback(Scheme::Light), Type::at(14.0, 12.0));
        // The chat's footer over a message box, as the desktop nests them.
        let docked = rune::col()
            .w_full()
            .shrink()
            .min_h(0.0)
            .child(
                rune::col().w_full().shrink().min_h(0.0).pb(8.0).child(aiden_feature_approvals::view_with(s, &p, &t)),
            )
            .child(rune::el().w_full().h(150.0));
        let footer = rune::col().w_full().shrink().min_h(0.0).child(docked);
        rune::col().w_full().h_full().child(rune::col().w_full().h(445.0).child(footer))
    }
    let steps: Vec<String> = (1..=24)
        .map(|n| format!("{n}. Review the changes in area {n} and note anything that needs a person."))
        .collect();
    let mut state = ApprovalsState::default();
    state.present(schedule_pending(scheduled_task(aiden_json::json!({ "prompt": (steps.join("\n").as_str()) }))), 1);
    let mut host = FakeApprovalsHost::new(state);
    host.window_height = Some(520.0);
    let mut h = Harness::mount(host, short, (424.0, 520.0), false);
    h.settle();
    let rects: Vec<(String, [f32; 4])> =
        h.elements().into_iter().filter_map(|e| Some((e.key.or(e.text)?, e.rect))).collect();
    let bottom = |key: &str| h.by_key(key).map(|n| n.info.rect[1] + n.info.rect[3]).expect("shown");
    assert!(bottom(CARD_KEY) <= 287.5, "{rects:#?}");
    assert!(bottom("approval-actions") <= bottom(CARD_KEY) - 15.5, "{rects:#?}");
}

/// ts: a subagent's web search reaches the owner as a plain card with its whole request
#[test]
fn a_subagents_web_search_reaches_the_owner_as_a_plain_card_with_its_whole_request() {
    let summary = aiden_subagents::outbound_approval_v2::subagent_outbound_approval_summary_v2(
        &aiden_subagents::outbound_approval_v2::SubagentOutboundToolBindingV2 {
            tool_name: "web_search".to_owned(),
            kind: aiden_subagents::outbound_approval_v2::SubagentOutboundToolKindV2::Web,
            mcp: None,
        },
        &serde_json::json!({ "query": "best hikes near Boulder" }),
    )
    .expect("web summary");
    let mut h = mount(pending("web_search", &summary));
    assert!(card_named(&h, "Review before Web search"));
    let shown = subtree_texts(&h, CARD_KEY)
        .into_iter()
        .find(|t| t.starts_with("Search the public web"))
        .expect("whole request summary shown");
    assert_eq!(shown, summary, "every line of the request is shown");
    h.click("approval-allow");
    assert_eq!(h.state().decisions(), [("allow", None)]);
}

/// ts: a helper's card is named for the helper and takes focus itself, so moving to it answers nothing
#[test]
fn a_helpers_card_is_named_for_the_helper_and_takes_focus_itself_so_moving_to_it_answers_nothing() {
    let mut p = PendingApproval::new("grant-1", "subagent", "Allow writes for Code scout");
    p.can_allow = true;
    p.details = Some(aiden_json::json!({
        "kind": "subagent-run-grant",
        "lane": "write",
        "runId": "run-1",
        "childLabel": "Code scout",
        "workspaceLabel": "Docs",
        "worktreeLabel": null,
        "isManagedWorktree": false,
        "workspaceRevisionPrefix": "0123456789ab",
        "fullHostAccess": false,
        "noRollback": false,
    }));
    let mut h = mount(p);
    let card = h.by_key(CARD_KEY).expect("card");
    assert_eq!(card.info.role, "region");
    assert!(card.name().is_some_and(|n| n.starts_with("Request from Code scout: ")), "got {:?}", card.name());
    h.focus(CARD_KEY);
    assert_eq!(h.focused_node().map(|n| n.key().to_owned()), Some(CARD_KEY.to_owned()));
    // Enter or Space on the focused card is not a decision.
    h.press("Enter");
    h.press(" ");
    assert!(h.state().decisions().is_empty());
}

/// ts: a Bot's card names the Bot, keeps its own Always, and notes how often it was allowed
#[test]
fn a_bots_card_names_the_bot_keeps_its_own_always_and_notes_how_often_it_was_allowed() {
    let mut p = PendingApproval::new("wait-1", "calendar__create_event", "Create event");
    p.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Always];
    p.notes = vec!["You’ve allowed this 3 times in the last 2 weeks.".to_owned()];

    let mut state = ApprovalsState {
        requester: "Ada".to_owned(),
        always_option: Some(AlwaysOption {
            label: "Always allow for Ada".to_owned(),
            hint: "Ada won’t ask again for this.".to_owned(),
        }),
        ..ApprovalsState::default()
    };
    state.present(p, 1);

    let mut h = Harness::mount(FakeApprovalsHost::new(state), view, (560.0, 720.0), false);
    h.settle();

    assert!(card_named(&h, "Request from Ada: Review before Calendar create event"));
    let texts = subtree_texts(&h, CARD_KEY);
    assert!(texts.iter().any(|t| t == "Ada is paused until you choose."), "texts: {texts:?}");
    assert!(texts.iter().any(|t| t == "You’ve allowed this 3 times in the last 2 weeks."), "texts: {texts:?}");
    let status_texts = subtree_texts(&h, "approval-live-status");
    assert_eq!(status_texts, vec!["Ada needs approval for Calendar create event"]);

    h.click("approval-more");
    assert_eq!(menu_items(&h), vec!["Always allow for AdaAda won’t ask again for this."]);
    h.click("approval-remember-always");
    assert_eq!(h.state().decisions(), [("allow", Some("always"))]);
}

/// ts: while Aiden Live is on an approval, the card says whether to speak or tap
#[test]
fn while_aiden_live_is_on_an_approval_the_card_says_whether_to_speak_or_tap() {
    let mut state = ApprovalsState { live_voice: Some(LiveVoiceApprovalMode::Voice), ..ApprovalsState::default() };
    state.present(PendingApproval::new("approval-1", "run_command", "Run command: npm test"), 1);

    let mut h = Harness::mount(FakeApprovalsHost::new(state), view, (560.0, 720.0), false);
    h.settle();

    let notes = h.all_by_role("note");
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].name(), Some("Live is listening. Say “allow” or “deny”."));

    assert_eq!(
        subtree_texts(&h, "approval-live-status"),
        ["Approval needed for Run command. Live is listening: say allow or deny"]
    );

    h.update(|host, _| host.state.live_voice = Some(LiveVoiceApprovalMode::Tap));
    let notes = h.all_by_role("note");
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].name(), Some("Live can’t answer this one. Tap to choose."));

    h.update(|host, _| host.state.live_voice = None);
    assert!(h.all_by_role("note").is_empty(), "no hint when Live is not on it");
}

/// rust-only: `ChatApprovalCard` wraps the card in `<LiveGuard guard="you">`, and its portaled menu
/// carries the guard along; TS covers the guard itself in `live-guard.test.tsx`.
#[test]
fn aiden_live_can_never_press_an_approvals_buttons_or_its_menu() {
    let guard_of = |h: &Harness<FakeApprovalsHost>, key: &str| {
        let (x, y) = h.by_key(key).unwrap_or_else(|| panic!("{key}")).center();
        let picked = h.rt.element_at(x, y).expect("drawn");
        assert!(picked.path().contains(key), "{key} is on top, not {}", picked.path());
        picked_live_guard(&picked)
    };
    let mut p = PendingApproval::new("approval-1", "run_command", "Run command: npm test");
    p.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Always];
    let mut h = mount_with(p, 1, false);
    for key in ["approval-deny", "approval-allow", "approval-more"] {
        assert_eq!(guard_of(&h, key), Some("you"), "{key}");
    }
    h.click("approval-more");
    h.settle();
    assert_eq!(guard_of(&h, "approval-remember-always"), Some("you"));

    let mut access = PendingApproval::new("approval-2", "computer_use", "Use your Mac");
    access.details = Some(aiden_json::json!({ "kind": "computer-use-access" }));
    let h = mount_with(access, 1, false);
    assert_eq!(subtree_texts(&h, "approval-live-status"), ["Approval needed for Computer Use"]);
    assert_eq!(guard_of(&h, "approval-allow"), Some("you"), "the Computer Use card too");
}

/// rust-only: `disabledReason` shows its note, blocks every answer, and hides the Live hint.
#[test]
fn a_card_that_cannot_be_answered_here_says_why_and_takes_no_answer() {
    let mut p = PendingApproval::new("approval-1", "run_command", "Run command: npm test");
    p.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Always];
    let mut state = ApprovalsState { live_voice: Some(LiveVoiceApprovalMode::Voice), ..ApprovalsState::default() };
    state.present(p, 1);
    let mut host = FakeApprovalsHost::new(state);
    host.disabled_reason = Some("Studio is offline.".to_owned());
    let mut h = Harness::mount(host, view, (560.0, 720.0), false);
    h.settle();

    assert!(subtree_texts(&h, CARD_KEY).iter().any(|t| t == "Studio is offline."));
    assert_eq!(h.all_by_role("note").len(), 1, "only the reason, not the Live hint");
    assert_eq!(subtree_texts(&h, "approval-live-status"), ["Approval needed for Run command"]);
    for key in ["approval-deny", "approval-allow", "approval-more"] {
        h.click(key);
    }
    h.settle();
    assert!(h.state().decisions().is_empty());
    assert!(h.all_by_role("menuitem").is_empty());
}

/// rust-only: a key or click meant for the drawn card does not answer the next one that took its place
#[test]
fn an_answer_goes_only_to_the_approval_that_was_drawn() {
    /// The next approval arrives just before the key or the click is handled.
    fn overtaken(host: &FakeApprovalsHost, cx: &mut rune::Cx<FakeApprovalsHost>) -> rune::El {
        fn overtake(h: &mut FakeApprovalsHost) {
            if h.state.pending.as_ref().is_some_and(|pending| pending.approval_id != "next") {
                let next = PendingApproval { approval_id: "next".to_owned(), ..pending("bash", "rm -r build") };
                h.state.present(next, 1);
            }
        }
        rune::col().w_full().h_full().child(view(host, cx)).on_key_preview(|h: &mut FakeApprovalsHost, _, _| {
            overtake(h);
            false
        })
    }
    let mut state = ApprovalsState::default();
    state.present(pending("bash", "npm test"), 1);
    state.keyboard_shortcuts = true;
    let host = FakeApprovalsHost { with_composer: true, ..FakeApprovalsHost::new(state) };
    let mut h = Harness::mount(host, overtaken, (900.0, 720.0), false);
    h.settle();
    h.focus(MESSAGE_BOX_KEY);
    h.press("mod+Enter");
    assert_eq!(h.state().decisions(), []);
    h.settle();
    h.press("mod+Enter");
    assert_eq!(h.state().decisions(), [("allow", None)], "the one now on screen can be answered");
}
