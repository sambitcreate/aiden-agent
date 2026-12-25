//! port-of: renderer/lib/slash-command-core.test.ts

use aiden_slash::catalog::{SLASH_COMMANDS, SkillCatalogEntry, SkillInvocationV1};
use aiden_slash::core::{
    Direction, SLASH_PAGE_SIZE, SelectedSkillComposerAction as Action, SelectedSkillComposerState,
    SelectedSkillInvocation, SelectedSkillStatus, SkillCatalogState, SlashActionSnapshot, SlashResult, SlashSession,
    SlashSessionKind, SlashSessionTracker, SlashTriggerInput, complete_slash_command_token, consume_slash_token,
    derive_slash_session, dismiss_slash_session, failed_send_attachments, failed_send_draft, move_slash_selection,
    page_slash_selection, parse_submitted_slash_command_default as parse_submitted, quote_leading_command,
    quote_submitted_command, rank_slash_results, selected_skill_composer_reducer, selected_skill_status,
    slash_action_commit_is_current, slash_action_draft_commit_is_current, slash_tab_accepts_selection,
    successful_send_attachment_remainder, update_slash_session_tracker,
};

/// `index.toString(36).padStart(43, "0")`.
fn invocation_id(index: u32) -> String {
    let digits = "0123456789abcdefghijklmnopqrstuvwxyz".as_bytes();
    let mut n = index;
    let mut out = Vec::new();
    loop {
        out.push(digits[(n % 36) as usize] as char);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    let base36: String = out.into_iter().rev().collect();
    format!("sk1_{base36:0>43}")
}

/// The TS `input(draft, caret)` helper: a collapsed caret and a tracker derived from the draft.
fn session(draft: &str, caret: usize) -> Option<SlashSession> {
    let tracker = update_slash_session_tracker(None, draft);
    session_with(draft, caret, &tracker)
}

fn session_at_end(draft: &str) -> Option<SlashSession> {
    session(draft, draft.len())
}

fn session_with(draft: &str, caret: usize, tracker: &SlashSessionTracker) -> Option<SlashSession> {
    derive_slash_session(&SlashTriggerInput {
        draft,
        selection_start: caret,
        selection_end: caret,
        composing: false,
        tracker: Some(tracker),
    })
}

fn invocation(index: u32, name: &str) -> SkillInvocationV1 {
    SkillInvocationV1 { invocation_id: invocation_id(index), display_name: name.into(), source: "workspace" }
}

fn selected(index: u32, name: &str) -> SelectedSkillInvocation {
    SelectedSkillInvocation { workspace_id: "workspace-a".into(), invocation: invocation(index, name) }
}

fn skill(index: u32, name: &str, description: &str, source: &'static str) -> SkillCatalogEntry {
    SkillCatalogEntry {
        invocation_id: invocation_id(index),
        name: name.into(),
        description: description.into(),
        source,
        available: true,
        unavailable_reason: None,
    }
}

fn state_name(status: &SelectedSkillStatus<'_>) -> &'static str {
    match status {
        SelectedSkillStatus::Valid(_) => "valid",
        SelectedSkillStatus::Checking(_) => "checking",
        SelectedSkillStatus::Invalid(_) => "invalid",
    }
}

/// ts: selected skills revalidate by exact opaque ID and workspace without rebinding
#[test]
fn selected_skills_revalidate_by_exact_opaque_id_and_workspace_without_rebinding() {
    let chosen = selected(1, "Review");
    let exact = [skill(1, "Review", "Review changes", "workspace")];
    let status = |workspace: &str, catalog: Option<&[SkillCatalogEntry]>, state| {
        state_name(&selected_skill_status(&chosen, Some(workspace), catalog, state))
    };
    assert_eq!(status("workspace-a", None, SkillCatalogState::Loading), "checking");
    assert_eq!(status("workspace-a", Some(&exact), SkillCatalogState::Ready), "valid");
    assert_eq!(status("workspace-a", Some(&exact), SkillCatalogState::Loading), "checking");
    assert_eq!(status("workspace-b", Some(&exact), SkillCatalogState::Ready), "invalid");
    assert_eq!(status("workspace-a", Some(&exact), SkillCatalogState::Error), "invalid");
    let other = [skill(2, "Review", "Review changes", "workspace")];
    assert_eq!(status("workspace-a", Some(&other), SkillCatalogState::Ready), "invalid");
}

/// ts: selected skill interactions replace, remove, and clear only the accepted snapshot
#[test]
fn selected_skill_interactions_replace_remove_and_clear_only_the_accepted_snapshot() {
    let first = selected(1, "Review");
    let second = selected(2, "Test");
    let mut state =
        selected_skill_composer_reducer(&SelectedSkillComposerState::default(), Action::Select(first.clone()));
    assert_eq!(state.selected.as_ref(), Some(&first));
    let submitted_revision = state.revision;
    state = selected_skill_composer_reducer(&state, Action::Select(second.clone()));
    assert_eq!(state.selected.as_ref(), Some(&second), "a second palette choice replaces the first");
    assert_eq!(
        selected_skill_composer_reducer(&state, Action::SendSucceeded { submitted_revision }).selected,
        Some(second),
        "a late send success cannot erase a replacement"
    );
    let removed = selected_skill_composer_reducer(&state, Action::Remove);
    assert_eq!(removed.selected, None);
    state = selected_skill_composer_reducer(&removed, Action::Select(first));
    assert_eq!(
        selected_skill_composer_reducer(&state, Action::SendSucceeded { submitted_revision: state.revision }).selected,
        None,
        "an accepted send consumes its exact selected skill"
    );
}

/// ts: optimistic skill clearing restores only the rejected send it still owns
#[test]
fn optimistic_skill_clearing_restores_only_the_rejected_send_it_still_owns() {
    let chosen = selected(1, "Review");
    let replacement = selected(2, "Test");
    let mut state = selected_skill_composer_reducer(
        &SelectedSkillComposerState { selected: Some(chosen.clone()), revision: 4 },
        Action::SendStarted { submitted_revision: 4 },
    );
    assert_eq!(state, SelectedSkillComposerState { selected: None, revision: 5 });
    assert_eq!(
        selected_skill_composer_reducer(
            &state,
            Action::SendFailed { optimistic_revision: 5, submitted: Some(chosen.clone()) }
        ),
        SelectedSkillComposerState { selected: Some(chosen.clone()), revision: 6 }
    );

    state = selected_skill_composer_reducer(&state, Action::Select(replacement.clone()));
    assert_eq!(
        selected_skill_composer_reducer(
            &state,
            Action::SendFailed { optimistic_revision: 5, submitted: Some(chosen.clone()) }
        )
        .selected,
        Some(replacement.clone()),
        "a rejected send cannot overwrite a newer skill choice"
    );

    // Restoring a taken-back prompt's skill fills an empty composer without overwriting a replacement.
    assert_eq!(
        selected_skill_composer_reducer(
            &SelectedSkillComposerState { selected: None, revision: 10 },
            Action::Restore(chosen.clone())
        ),
        SelectedSkillComposerState { selected: Some(chosen.clone()), revision: 11 }
    );
    let replaced = SelectedSkillComposerState { selected: Some(replacement), revision: 12 };
    assert_eq!(selected_skill_composer_reducer(&replaced, Action::Restore(chosen)), replaced);
}

fn ids(items: &[&'static str]) -> Vec<&'static str> {
    items.to_vec()
}

/// ts: rejected send reconciliation retains submitted and newer composer payloads
#[test]
fn rejected_send_reconciliation_retains_submitted_and_newer_composer_payloads() {
    assert_eq!(failed_send_draft("First message", ""), "First message");
    assert_eq!(failed_send_draft("First message", "First message"), "First message");
    assert_eq!(failed_send_draft("First message", "Next message"), "First message\n\nNext message");
    assert_eq!(
        failed_send_attachments(&ids(&["sent", "shared"]), &ids(&["shared", "new"]), |id| id),
        ["sent", "shared", "new"]
    );
}

/// ts: successful send cleanup preserves only payload fields changed while start was pending
#[test]
fn successful_send_cleanup_preserves_only_payload_fields_changed_while_start_was_pending() {
    let sent = ids(&["sent"]);
    assert!(successful_send_attachment_remainder(&sent, &sent, true, |id| id).is_empty());
    assert_eq!(successful_send_attachment_remainder(&ids(&["sent", "new"]), &sent, false, |id| id), ["new"]);
    assert!(successful_send_attachment_remainder(&[], &sent, false, |id: &&str| id).is_empty());
}

/// ts: slash trigger requires the first non-whitespace token and a collapsed caret inside it
#[test]
fn slash_trigger_requires_the_first_non_whitespace_token_and_a_collapsed_caret_inside_it() {
    assert_eq!(session_at_end("hello /model"), None);
    let tracker = update_slash_session_tracker(None, "/model");
    let composing = SlashTriggerInput {
        draft: "/model",
        selection_start: 6,
        selection_end: 6,
        composing: true,
        tracker: Some(&tracker),
    };
    assert_eq!(derive_slash_session(&composing), None);
    let ranged = SlashTriggerInput {
        draft: "/model",
        selection_start: 1,
        selection_end: 2,
        composing: false,
        tracker: Some(&tracker),
    };
    assert_eq!(derive_slash_session(&ranged), None);
    assert_eq!(session("/model later", 9), None);
    assert_eq!(
        session("  /model task", 5),
        Some(SlashSession {
            kind: SlashSessionKind::Command,
            trigger: '/',
            token_start: 2,
            token_end: 8,
            token: "/model".into(),
            query: "model".into(),
            argument: " task".into(),
            session_key: "1:/model".into(),
        })
    );
    assert_eq!(
        session("  $review task", 5),
        Some(SlashSession {
            kind: SlashSessionKind::Skill,
            trigger: '$',
            token_start: 2,
            token_end: 9,
            token: "$review".into(),
            query: "review".into(),
            argument: " task".into(),
            session_key: "1:$review".into(),
        })
    );
    assert!(session_at_end("\n\t/model").is_some());
    assert_eq!(session_at_end("ordinary prose"), None);
}

/// ts: a typed path never opens the command or skill palette
#[test]
fn a_typed_path_never_opens_the_command_or_skill_palette() {
    assert_eq!(session_at_end("/tmp/x"), None);
    assert_eq!(session_at_end("\n\t/Users/private"), None);
    assert_eq!(session_at_end("/etc/hosts is missing"), None);
    // The caret before the second slash still sits in a path word.
    assert_eq!(session("/etc/hosts", 3), None);
    assert_eq!(session_at_end("$HOME/notes"), None);
    assert!(parse_submitted("/btw/notes.md").is_none());
    // Typing toward a path closes the palette once the second slash lands.
    assert!(session_at_end("/tmp").is_some());
    assert_eq!(session_at_end("/tmp/"), None);
    // A lone slash and ordinary commands still open it.
    assert!(session_at_end("/").is_some());
    // Only the first word counts, so an argument may still hold a path.
    assert_eq!(session("/model openai/gpt", 3).map(|s| s.query).as_deref(), Some("model"));
}

/// ts: escape remains sticky through caret and leading-space changes but a changed or retyped token resets it
#[test]
fn escape_remains_sticky_through_caret_and_leading_space_changes_but_a_changed_or_retyped_token_resets_it() {
    let mut tracker = update_slash_session_tracker(None, "/mod");
    tracker = dismiss_slash_session(&tracker);
    assert_eq!(session_with("/mod", 4, &tracker), None);

    tracker = update_slash_session_tracker(Some(&tracker), "  /mod");
    assert_eq!(session_with("  /mod", 4, &tracker), None);

    tracker = update_slash_session_tracker(Some(&tracker), "/mode");
    assert!(session_with("/mode", 5, &tracker).is_some());
    tracker = dismiss_slash_session(&tracker);
    tracker = update_slash_session_tracker(Some(&tracker), "");
    tracker = update_slash_session_tracker(Some(&tracker), "/mode");
    assert!(session_with("/mode", 5, &tracker).is_some());
}

/// ts: token consumption preserves exact whitespace, newlines, and indentation
#[test]
fn token_consumption_preserves_exact_whitespace_newlines_and_indentation() {
    let draft = "  $review\n\n    Keep indentation";
    let found = session(draft, 5).unwrap();
    assert_eq!(found.argument, "\n\n    Keep indentation");
    assert_eq!(consume_slash_token(draft, &found), "  \n\n    Keep indentation");
    assert_eq!(consume_slash_token("changed", &found), "changed");
}

fn first_id(query: &str, skills: &[SkillCatalogEntry], kind: SlashSessionKind) -> Option<String> {
    rank_slash_results(query, skills, kind, &SLASH_COMMANDS).unwrap().results.first().map(|r| r.id().to_owned())
}

/// ts: commands and skills rank only inside their explicit trigger namespace
#[test]
fn commands_and_skills_rank_only_inside_their_explicit_trigger_namespace() {
    let skills = [skill(1, "Model auditor", "Review model metadata", "workspace")];
    assert_eq!(first_id("models", &skills, SlashSessionKind::Command).as_deref(), Some("slash-option-command-model"));
    assert_eq!(first_id("rev", &skills, SlashSessionKind::Command).as_deref(), Some("slash-option-command-review"));
    assert_eq!(
        first_id("auditor", &skills, SlashSessionKind::Skill),
        Some(format!("slash-option-skill-{}", invocation_id(1)))
    );
    assert!(
        !rank_slash_results("mdl", &skills, SlashSessionKind::Command, &SLASH_COMMANDS).unwrap().results.is_empty()
    );
    // /mcp stays an alias of /connectors.
    assert_eq!(first_id("mcp", &skills, SlashSessionKind::Command).as_deref(), Some("slash-option-command-connectors"));
    assert_eq!(
        rank_slash_results("model", &skills, SlashSessionKind::Skill, &SLASH_COMMANDS).unwrap().results.len(),
        1
    );
    let commands = rank_slash_results("", &skills, SlashSessionKind::Command, &SLASH_COMMANDS).unwrap();
    assert!(commands.results.iter().all(|r| matches!(r, SlashResult::Command { .. })));
    let only_skills = rank_slash_results("", &skills, SlashSessionKind::Skill, &SLASH_COMMANDS).unwrap();
    assert!(only_skills.results.iter().all(|r| matches!(r, SlashResult::Skill { .. })));
    let astral = [skill(2, "\u{1F600} alpha xray", "", "workspace")];
    assert_eq!(
        first_id("\u{1F600}x", &astral, SlashSessionKind::Skill),
        Some(format!("slash-option-skill-{}", invocation_id(2)))
    );
}

/// ts: ranking is deterministic, DOM-safe, source ordered, and capped after all 500 entries
#[test]
fn ranking_is_deterministic_dom_safe_source_ordered_and_capped_after_all_500_entries() {
    let skills: Vec<SkillCatalogEntry> = (0..500u32)
        .map(|index| {
            let name = if index == 499 { "Exact last match".to_owned() } else { format!("Skill {index:03}") };
            let source = if index % 3 == 0 {
                "configured"
            } else if index % 2 == 1 {
                "global"
            } else {
                "workspace"
            };
            skill(index, &name, "", source)
        })
        .collect();
    let reversed: Vec<SkillCatalogEntry> = skills.iter().rev().cloned().collect();
    let ranked = rank_slash_results("", &reversed, SlashSessionKind::Skill, &SLASH_COMMANDS).unwrap();
    let reranked = rank_slash_results("", &skills, SlashSessionKind::Skill, &SLASH_COMMANDS).unwrap();
    let ids = |results: &[SlashResult<'_>]| results.iter().map(|r| r.id().to_owned()).collect::<Vec<_>>();
    assert_eq!(ids(&ranked.results), ids(&reranked.results));
    assert_eq!(ranked.results.len(), 100);
    assert!(ranked.truncated);
    assert!(ranked.results.iter().all(|r| {
        r.id().strip_prefix("slash-option-").is_some_and(|rest| {
            !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
    }));
    assert_eq!(
        first_id("Exact last match", &skills, SlashSessionKind::Skill),
        Some(format!("slash-option-skill-{}", invocation_id(499)))
    );
    let mut too_many = skills.clone();
    too_many.push(skills[0].clone());
    assert!(rank_slash_results("", &too_many, SlashSessionKind::Skill, &SLASH_COMMANDS).is_err());
}

/// ts: oversized Unicode queries do not open or rank
#[test]
fn oversized_unicode_queries_do_not_open_or_rank() {
    assert_eq!(session_at_end(&format!("/{}", "\u{1F600}".repeat(257))), None);
    assert_eq!(session_at_end(&format!("${}", "\u{1F600}".repeat(257))), None);
    assert!(rank_slash_results(&"\u{1F600}".repeat(257), &[], SlashSessionKind::Command, &SLASH_COMMANDS).is_err());
}

/// ts: keyboard selection wraps while skipping unavailable results
#[test]
fn keyboard_selection_wraps_while_skipping_unavailable_results() {
    let ranked = rank_slash_results("", &[], SlashSessionKind::Command, &SLASH_COMMANDS).unwrap();
    let results = ranked.results;
    let selectable =
        |result: &SlashResult<'_>| matches!(result, SlashResult::Command { command, .. } if command.name != "new");
    let first = move_slash_selection(&results, None, Direction::Next, selectable).unwrap();
    assert_ne!(first, "slash-option-command-new");
    let previous = move_slash_selection(&results, Some(first), Direction::Previous, selectable).unwrap();
    assert_ne!(previous, first);
    let selectable_results: Vec<&SlashResult<'_>> = results.iter().filter(|r| selectable(r)).collect();
    assert_eq!(
        page_slash_selection(&results, None, Direction::Previous, selectable, SLASH_PAGE_SIZE),
        selectable_results.last().map(|r| r.id())
    );
}

fn snapshot(draft: &str, epoch: u64, interaction_revision: u64, blocked: bool) -> SlashActionSnapshot {
    SlashActionSnapshot { draft: draft.into(), epoch, interaction_revision, blocked }
}

/// ts: an async action only commits against the exact unblocked draft session it started from
#[test]
fn an_async_action_only_commits_against_the_exact_unblocked_draft_session_it_started_from() {
    let expected = snapshot("/copy", 3, 7, false);
    assert!(slash_action_commit_is_current(&expected, &expected));
    assert!(!slash_action_commit_is_current(&expected, &snapshot("/copy later", 4, 8, false)));
    assert!(!slash_action_commit_is_current(&expected, &snapshot("/copy", 3, 8, false)));
    assert!(!slash_action_commit_is_current(&expected, &snapshot("/copy", 3, 7, true)));
}

/// ts: a session action may own focus while never consuming a changed draft
#[test]
fn a_session_action_may_own_focus_while_never_consuming_a_changed_draft() {
    let expected = ("/export", 4);
    assert!(slash_action_draft_commit_is_current(expected, expected));
    assert!(!slash_action_draft_commit_is_current(expected, ("/export later", 5)));
}

/// ts: Tab never accepts a slash option while its action is pending
#[test]
fn tab_never_accepts_a_slash_option_while_its_action_is_pending() {
    assert!(slash_tab_accepts_selection(1, false));
    assert!(!slash_tab_accepts_selection(1, true));
    assert!(!slash_tab_accepts_selection(2, false));
}

/// ts: a sent draft runs an argument command by name or alias and leaves other text alone
#[test]
fn a_sent_draft_runs_an_argument_command_by_name_or_alias_and_leaves_other_text_alone() {
    let (command, found) = parse_submitted("  /Generative-UI chart sales").unwrap();
    assert_eq!(command.name, "visualize");
    assert_eq!(found.token_start, 2);
    assert_eq!(found.argument, " chart sales");
    assert_eq!(consume_slash_token("  /Generative-UI chart sales", &found).trim(), "chart sales");
    assert_eq!(parse_submitted("/btw").map(|(c, _)| c.name), Some("btw"));
    assert_eq!(parse_submitted("/btw").map(|(_, s)| s.argument).as_deref(), Some(""));
    // Commands without an argument run only from the palette; Send keeps them as text.
    assert!(parse_submitted("/new please").is_none());
    assert!(parse_submitted("/visualizer of data").is_none());
    assert!(parse_submitted("$visualize chart").is_none());
    assert!(parse_submitted("Please /visualize this").is_none());
}

/// ts: completing a picked argument command replaces the partial token with its full name
#[test]
fn completing_a_picked_argument_command_replaces_the_partial_token_with_its_full_name() {
    let (visualize, _) = parse_submitted("/visualize").unwrap();
    assert_eq!(complete_slash_command_token("/visua", 0, visualize), ("/visualize ".to_owned(), 11));
    assert_eq!(complete_slash_command_token("  /gen", 2, visualize), ("  /visualize ".to_owned(), 13));
}

/// rust-only: a draft an app or a visual wrote never submits as a command, whatever it begins with
#[test]
fn a_draft_written_by_an_app_is_quoted_when_it_begins_with_a_command() {
    for command in SLASH_COMMANDS.iter() {
        for name in std::iter::once(&command.name).chain(command.aliases) {
            for draft in
                [format!("/{name}"), format!(" \n\u{feff}/{name} do it"), format!("/{}\u{a0}x", name.to_uppercase())]
            {
                let quoted = quote_leading_command(&draft);
                assert!(quoted.starts_with("> /"), "{draft:?} became {quoted:?}");
                assert!(parse_submitted(&quoted).is_none(), "{quoted:?}");
            }
        }
    }
    // Enter in the open palette completes a word that a command only begins with, so it is quoted too.
    for begun in ["/setting", "/", "/se\npage", "\u{a0}/unt npm test", "/no-such-command"] {
        assert!(quote_leading_command(begun).starts_with("> /"), "{begun:?}");
    }
    for words in ["Summarize card 9", "/tmp/report.txt is empty", "either/or", "/opt/tools", "See /goal", ""] {
        assert_eq!(quote_leading_command(words), words);
    }
}

/// rust-only: a saved message may be the person's own, so only one that Send would run is quoted
#[test]
fn a_saved_message_is_quoted_only_when_send_would_run_it() {
    for runs in ["/until npm test", "/Goal ship it", "/visualize\nsales by month", " \u{feff}/btw why"] {
        let quoted = quote_submitted_command(runs);
        assert!(quoted.starts_with("> /"), "{runs:?} became {quoted:?}");
        assert!(parse_submitted(&quoted).is_none(), "{quoted:?}");
    }
    for words in [
        "/settings",
        "/settings page crashes on open",
        "/setting",
        "/tmp/report.txt is empty",
        "Why does /goal stop?",
        "",
    ] {
        assert_eq!(quote_submitted_command(words), words);
    }
}
