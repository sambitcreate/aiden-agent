//! port-of: renderer/lib/hosts/remote-bot-session.test.ts

use aiden_feature_bots_pages::chat_pause::BotSessionState;
use aiden_feature_bots_pages::remote_bot_session::{
    RemoteBotAccessRequest, RemoteBotActivity, RemoteBotApproval, RemoteBotEventKind, RemoteBotHandoff, RemoteBotPlan,
    RemoteBotPlanItem, RemoteBotPlanStep, RemoteBotQueuedMessage, RemoteBotSessionEntriesPage, RemoteBotSessionEntry,
    RemoteBotSessionEvent, RemoteBotSessionFollowerState, RemoteBotSessionGap, RemoteBotSessionWire,
    apply_remote_bot_session_event, carry_older_remote_bot_entries, host_serves_bot_handoffs, host_shares_bot_sessions,
    remote_bot_plan_view, remote_bot_session_gap, remote_bot_session_gap_description, remote_bot_session_view,
    with_older_remote_bot_entries, with_reread_older_remote_bot_entries,
};
use aiden_feature_bots_pages::transcript_rows::{
    BotChatActivityLevel, BotQueuedMode, BotTranscriptRow, BotTranscriptRowOptions, bot_transcript_rows,
};
use aiden_feature_bots_pages::turns::BotTranscriptEntry;

fn msg(id: &str, role: &str, text: &str) -> RemoteBotSessionEntry {
    RemoteBotSessionEntry::Message {
        id: id.to_owned(),
        role: role.to_owned(),
        text: text.to_owned(),
        label: None,
        interrupted: false,
        created_at: None,
    }
}

fn wire_session(seq: u64, entries: Vec<RemoteBotSessionEntry>) -> RemoteBotSessionWire {
    RemoteBotSessionWire {
        bot_id: "bot_1".to_owned(),
        epoch: "e1".to_owned(),
        seq,
        state: "idle".to_owned(),
        entries,
        partial: None,
        has_older: false,
        approval: None,
        handoff: None,
        access_request: None,
        plan: None,
        activity: None,
        queued: Vec::new(),
        question: None,
    }
}

fn base_wire() -> RemoteBotSessionWire {
    wire_session(4, vec![msg("m1", "user", "Plan my week"), msg("m2", "assistant", "Here is the plan.")])
}

fn ev(seq: u64, kind: RemoteBotEventKind) -> RemoteBotSessionEvent {
    RemoteBotSessionEvent { bot_id: "bot_1".to_owned(), epoch: "e1".to_owned(), seq, kind }
}

fn page(
    entries: Vec<RemoteBotSessionEntry>,
    has_older: bool,
    older_cursor: Option<&str>,
) -> RemoteBotSessionEntriesPage {
    RemoteBotSessionEntriesPage {
        bot_id: "bot_1".to_owned(),
        epoch: "e1".to_owned(),
        host_count: Some(entries.len()),
        entries,
        has_older,
        older_cursor: older_cursor.map(str::to_owned),
    }
}

/// ts: the host's session draws as the same transcript rows a local Bot chat shows
#[test]
fn the_hosts_session_draws_as_the_same_transcript_rows_a_local_bot_chat_shows() {
    let mut w = base_wire();
    w.state = "running".to_owned();
    w.partial = Some("Checking your calendar".to_owned());
    w.entries = vec![
        RemoteBotSessionEntry::Message {
            id: "m1".to_owned(),
            role: "user".to_owned(),
            text: "Daily check-in".to_owned(),
            label: Some("Morning routine".to_owned()),
            interrupted: false,
            created_at: None,
        },
        RemoteBotSessionEntry::Message {
            id: "m2".to_owned(),
            role: "assistant".to_owned(),
            text: "Cut off".to_owned(),
            label: None,
            interrupted: true,
            created_at: None,
        },
        RemoteBotSessionEntry::FailedTurn {
            id: "m2:failed".to_owned(),
            retry_text: Some("Try again".to_owned()),
            created_at: None,
        },
        RemoteBotSessionEntry::ConnectCard {
            id: "c1".to_owned(),
            plugin_id: "notion".to_owned(),
            name: "Notion".to_owned(),
            reason: "To read your notes".to_owned(),
            status: "pending".to_owned(),
        },
    ];
    w.queued = vec![RemoteBotQueuedMessage {
        submission_id: "s9".to_owned(),
        mode: "queue".to_owned(),
        text: "and Friday?".to_owned(),
    }];
    w.activity = Some(RemoteBotActivity { phase: "a_phase_from_a_newer_mac".to_owned(), started_at: 5, app: None });

    let view = remote_bot_session_view(&w);
    let rows = bot_transcript_rows(
        &view.snapshot.entries,
        view.snapshot.partial.as_deref(),
        &BotTranscriptRowOptions {
            running: view.snapshot.state.is_running(),
            level: BotChatActivityLevel::Summary,
            queued: view.snapshot.queued.clone(),
        },
    );
    let kinds: Vec<&str> = rows.iter().map(BotTranscriptRow::kind_name).collect();
    assert!(kinds.contains(&"routine"));
    assert!(kinds.contains(&"failed"));
    assert!(kinds.contains(&"connect"));
    assert!(kinds.contains(&"queued"));
    assert!(
        rows.iter().any(|r| matches!(r, BotTranscriptRow::Assistant { text, .. } if text == "Checking your calendar"))
    );
    assert_eq!(view.snapshot.activity.as_ref().unwrap().phase, "working");
    assert_eq!(view.snapshot.queued[0].mode, BotQueuedMode::FollowUp);
}

/// ts: a follower reads the session, then applies live events in order
#[test]
fn a_follower_reads_the_session_then_applies_live_events_in_order() {
    let mut f = RemoteBotSessionFollowerState::default();
    f.begin_start(Ok("sub_1".to_owned()));
    f.finish_read(Ok(base_wire()));
    assert_eq!(f.view.as_ref().unwrap().snapshot.entries.len(), 2);

    f.on_event(ev(5, RemoteBotEventKind::State("running".to_owned())));
    f.on_event(ev(6, RemoteBotEventKind::Partial("Thinking about".to_owned())));
    f.on_event(ev(
        7,
        RemoteBotEventKind::Approval(Some(RemoteBotApproval {
            wait_id: "w1".to_owned(),
            tool_call_id: "t1".to_owned(),
            tool_name: "bash".to_owned(),
            summary: "ls".to_owned(),
            can_allow: true,
        })),
    ));
    let v = f.view.as_ref().unwrap();
    assert!(v.snapshot.state.is_running());
    assert_eq!(v.snapshot.partial.as_deref(), Some("Thinking about"));
    assert_eq!(v.approval.as_ref().unwrap().wait_id, "w1");

    f.on_event(ev(8, RemoteBotEventKind::Entry(msg("m3", "assistant", "Done."))));
    f.on_event(ev(9, RemoteBotEventKind::Partial(String::new())));
    assert_eq!(f.view.as_ref().unwrap().snapshot.entries.last().unwrap().id(), "m3");
    assert_eq!(f.view.as_ref().unwrap().snapshot.partial, None);
    assert_eq!(f.read_count, 1);
    assert_eq!(f.stop().as_deref(), Some("sub_1"));
}

/// ts: an entry the host updates keeps its place in the transcript
#[test]
fn an_entry_the_host_updates_keeps_its_place_in_the_transcript() {
    let mut f = RemoteBotSessionFollowerState::default();
    f.begin_start(Ok("sub_1".to_owned()));
    f.finish_read(Ok(base_wire()));
    f.on_event(ev(5, RemoteBotEventKind::Entry(msg("m1", "user", "Plan my whole week"))));
    f.on_event(ev(6, RemoteBotEventKind::Entry(msg("m3", "assistant", "Done."))));
    let entries = &f.view.as_ref().unwrap().snapshot.entries;
    assert_eq!(entries.iter().map(BotTranscriptEntry::id).collect::<Vec<_>>(), vec!["m1", "m2", "m3"]);
    assert!(matches!(&entries[0], BotTranscriptEntry::User { text, .. } if text == "Plan my whole week"));
}

/// ts: a gap or a new epoch makes the follower read the session again; a snapshot replaces it outright
#[test]
fn a_gap_or_a_new_epoch_makes_the_follower_read_the_session_again_a_snapshot_replaces_it_outright() {
    let mut f = RemoteBotSessionFollowerState::default();
    f.begin_start(Ok("sub_1".to_owned()));
    f.finish_read(Ok(base_wire()));
    assert!(f.on_event(ev(7, RemoteBotEventKind::Partial("skipped ahead".to_owned()))));
    f.finish_read(Ok(wire_session(12, vec![])));
    assert_eq!(f.read_count, 2);
    assert_eq!(f.view.as_ref().unwrap().snapshot.seq, 12);
    assert_eq!(f.view.as_ref().unwrap().snapshot.partial, None);

    let mut e2 = wire_session(0, vec![]);
    e2.epoch = "e2".to_owned();
    assert!(!f.on_event(RemoteBotSessionEvent {
        bot_id: "bot_1".to_owned(),
        epoch: "e2".to_owned(),
        seq: 0,
        kind: RemoteBotEventKind::Snapshot(e2),
    }));
    assert_eq!(f.view.as_ref().unwrap().snapshot.epoch, "e2");
    assert_eq!(f.read_count, 2);
}

/// ts: events that arrive while the first read is in flight apply on top of it
#[test]
fn events_that_arrive_while_the_first_read_is_in_flight_apply_on_top_of_it() {
    let mut f = RemoteBotSessionFollowerState::default();
    f.begin_start(Ok("sub_1".to_owned()));
    f.on_event(ev(4, RemoteBotEventKind::Partial("already folded".to_owned())));
    f.on_event(ev(5, RemoteBotEventKind::Partial("new".to_owned())));
    f.finish_read(Ok(base_wire()));
    assert_eq!(f.view.as_ref().unwrap().snapshot.partial.as_deref(), Some("new"));
    assert_eq!(f.view.as_ref().unwrap().snapshot.seq, 5);
}

/// ts: a host that says the Bot is gone, or failed to answer, is reported, and reload retries
#[test]
fn a_host_that_says_the_bot_is_gone_or_failed_to_answer_is_reported_and_reload_retries() {
    let mut lost = RemoteBotSessionFollowerState::default();
    lost.begin_start(Ok("sub_1".to_owned()));
    lost.finish_read(Err((Some(404), "Not found.".to_owned())));
    assert!(lost.gone);

    let mut f = RemoteBotSessionFollowerState::default();
    f.begin_start(Ok("sub_1".to_owned()));
    f.finish_read(Err((None, "Studio isn't reachable.".to_owned())));
    assert_eq!(f.failed.as_deref(), Some("Studio isn't reachable."));
    f.reload(Ok("sub_1".to_owned()));
    f.finish_read(Ok(base_wire()));
    assert_eq!(f.failed, None);
    assert_eq!(f.view.as_ref().unwrap().snapshot.entries.len(), 2);

    f.on_stream_state("gone");
    assert!(f.gone);
}

/// ts: Try again after the stream could not be joined joins it again
#[test]
fn try_again_after_the_stream_could_not_be_joined_joins_it_again() {
    let mut f = RemoteBotSessionFollowerState::default();
    f.begin_start(Err("Studio isn't reachable.".to_owned()));
    f.finish_read(Err((None, "Studio isn't reachable.".to_owned())));
    assert_eq!(f.failed.as_deref(), Some("Studio isn't reachable."));

    f.reload(Ok("sub_2".to_owned()));
    f.finish_read(Ok(base_wire()));
    assert_eq!(f.subscription_joins, 2);
    assert_eq!(f.stream, "streaming");
    f.on_event(ev(5, RemoteBotEventKind::Partial("live again".to_owned())));
    assert_eq!(f.view.as_ref().unwrap().snapshot.partial.as_deref(), Some("live again"));
    assert_eq!(f.stop().as_deref(), Some("sub_2"));
}

/// ts: Try again after the host ended the stream as gone joins a new stream
#[test]
fn try_again_after_the_host_ended_the_stream_as_gone_joins_a_new_stream() {
    let mut f = RemoteBotSessionFollowerState::default();
    f.begin_start(Ok("sub_1".to_owned()));
    f.finish_read(Ok(base_wire()));
    f.on_stream_state("gone");
    assert!(f.gone);

    f.reload(Ok("sub_2".to_owned()));
    f.finish_read(Ok(base_wire()));
    assert_eq!(f.subscription_joins, 2);
    assert!(!f.gone);
    f.on_event(ev(5, RemoteBotEventKind::Partial("live again".to_owned())));
    assert_eq!(f.view.as_ref().unwrap().snapshot.partial.as_deref(), Some("live again"));
}

/// ts: only hosts that serve durable Bot sessions to this Mac get the Bot conversation
#[test]
fn only_hosts_that_serve_durable_bot_sessions_to_this_mac_get_the_bot_conversation() {
    let grants = ["bot:read", "bot:write", "chat:read", "chat:write"];
    assert!(host_shares_bot_sessions(&["bot-durable-session-v1"], &grants));
    assert!(!host_shares_bot_sessions(&[], &grants));
    assert!(!host_shares_bot_sessions(&["bot-durable-session-v1"], &["bot:read", "chat:read"]));
}

/// ts: a host that can't share a Bot's conversation is told the step that would help
#[test]
fn a_host_that_cant_share_a_bots_conversation_is_told_the_step_that_would_help() {
    let repair = ["bot-delete-v1", "bot-durable-session-v1"];
    assert_eq!(remote_bot_session_gap(&repair), RemoteBotSessionGap::Repair);
    assert!(remote_bot_session_gap_description(&repair, "Studio").contains("Pair this device with Studio again"));

    let server = ["bot-delete-v1"];
    assert_eq!(remote_bot_session_gap(&server), RemoteBotSessionGap::EnableDurable);
    let copy = remote_bot_session_gap_description(&server, "nas");
    assert!(copy.contains("aiden bots enable-durable"));
    assert!(copy.contains("on nas"));
    assert!(!copy.contains("Update Aiden"));

    assert_eq!(remote_bot_session_gap(&[]), RemoteBotSessionGap::Update);
    assert_eq!(
        remote_bot_session_gap_description(&[], "Old Mac"),
        "Update Aiden on Old Mac to chat with its Bots here."
    );
}

/// ts: a host's hand-off card, its answer and the person's pause reach this Mac as the shared fixture has them
#[test]
fn a_hosts_hand_off_card_its_answer_and_the_persons_pause_reach_this_mac_as_the_shared_fixture_has_them() {
    let mut w = base_wire();
    w.state = "running".to_owned();
    w.handoff = Some(RemoteBotHandoff {
        wait_id: "w-ho".to_owned(),
        kind: "action".to_owned(),
        action: "Enter the 2FA code your bank sent you".to_owned(),
        why: None,
        open_url: None,
        origin: None,
        target: None,
        takes_note: true,
    });
    let opened = remote_bot_session_view(&w);
    assert!(!opened.paused);
    assert!(opened.snapshot.state.is_running());

    let settled = apply_remote_bot_session_event(&opened, &ev(5, RemoteBotEventKind::Handoff(None))).unwrap();
    assert!(settled.handoff.is_none());
    let paused =
        apply_remote_bot_session_event(&settled, &ev(6, RemoteBotEventKind::State("paused".to_owned()))).unwrap();
    assert!(paused.paused);
    assert_eq!(paused.snapshot.state, BotSessionState::Idle);
    let resumed =
        apply_remote_bot_session_event(&paused, &ev(7, RemoteBotEventKind::State("interrupted".to_owned()))).unwrap();
    assert!(!resumed.paused);
    assert!(resumed.snapshot.state.is_interrupted());
}

/// ts: a host that does not send this Mac hand-offs shows the Mac-only line, and a pause as unavailable
#[test]
fn a_host_that_does_not_send_this_mac_hand_offs_shows_the_mac_only_line_and_a_pause_as_unavailable() {
    let mut w = base_wire();
    w.state = "unavailable".to_owned();
    w.entries.push(msg(
        "handoff-notice:1",
        "assistant",
        "Scout needs you on your computer: Enter the 2FA code your bank sent you",
    ));
    let opened = remote_bot_session_view(&w);
    assert!(opened.handoff.is_none());
    assert!(!opened.paused);
    assert_eq!(opened.snapshot.state, BotSessionState::Unavailable);
}

/// ts: only a host that granted this Mac bot:handoffs gets hand-off answers and Pause from here
#[test]
fn only_a_host_that_granted_this_mac_bot_handoffs_gets_hand_off_answers_and_pause_from_here() {
    assert!(host_serves_bot_handoffs(&["bot:read", "bot:write", "bot:handoffs"]));
    assert!(!host_serves_bot_handoffs(&["bot:read", "bot:write", "bot:activity"]));
}

/// ts: something newer than this Mac reads makes the follower read the session again
#[test]
fn something_newer_than_this_mac_reads_makes_the_follower_read_the_session_again() {
    let mut f = RemoteBotSessionFollowerState::default();
    f.begin_start(Ok("sub_1".to_owned()));
    f.finish_read(Ok(base_wire()));
    f.on_resync();
    f.finish_read(Ok(wire_session(9, vec![])));
    assert_eq!(f.read_count, 2);
    assert_eq!(f.view.as_ref().unwrap().snapshot.seq, 9);
}

/// ts: a burst of unreadable frames during a read becomes one follow-up read, and its answer is adopted
#[test]
fn a_burst_of_unreadable_frames_during_a_read_becomes_one_follow_up_read_and_its_answer_is_adopted() {
    let mut f = RemoteBotSessionFollowerState::default();
    f.begin_start(Ok("sub_1".to_owned()));
    f.finish_read(Ok(base_wire()));
    f.on_resync();
    assert_eq!(f.read_count, 2);
    for _ in 0..12 {
        f.on_resync();
    }
    assert_eq!(f.read_count, 2, "no overlapping reads while one is out");
    let follow_up = f.finish_read(Ok(wire_session(7, vec![])));
    assert!(follow_up);
    assert_eq!(f.view.as_ref().unwrap().snapshot.seq, 7);
    assert_eq!(f.read_count, 3);
    f.finish_read(Ok(wire_session(9, vec![])));
    assert_eq!(f.view.as_ref().unwrap().snapshot.seq, 9);
    assert_eq!(f.read_count, 3);
}

/// ts: a host's access card reaches this Mac's chat as the card it answers by wait id, and a cleared frame takes it away
#[test]
fn a_hosts_access_card_reaches_this_macs_chat_as_the_card_it_answers_by_wait_id_and_a_cleared_frame_takes_it_away() {
    let mut w = base_wire();
    w.access_request = Some(RemoteBotAccessRequest {
        wait_id: "access-55".to_owned(),
        target: "folder".to_owned(),
        label: "Reports".to_owned(),
        place: Some("~/Reports".to_owned()),
        why: "Summarize reports.".to_owned(),
        choices: vec!["not_now".to_owned(), "once".to_owned()],
        approval_count: None,
    });
    let view = remote_bot_session_view(&w);
    let acc = view.snapshot.access_request.as_ref().unwrap();
    assert_eq!(acc.wait_id, "access-55");
    assert_eq!(acc.tool_call_id, "access-55");
    let cleared = apply_remote_bot_session_event(&view, &ev(5, RemoteBotEventKind::AccessRequest(None))).unwrap();
    assert_eq!(cleared.snapshot.seq, 5);
    assert!(cleared.snapshot.access_request.is_none());
}

/// ts: a host's plan reaches this Mac's chat as the plan card, and every change to it is a new revision
#[test]
fn a_hosts_plan_reaches_this_macs_chat_as_the_plan_card_and_every_change_to_it_is_a_new_revision() {
    let p1 = RemoteBotPlan {
        plan_id: "plan-1".to_owned(),
        status: "pending".to_owned(),
        title: "Clean inbox".to_owned(),
        why: "Archive old mail".to_owned(),
        steps: vec![RemoteBotPlanStep { text: "Scan".to_owned(), status: "pending".to_owned() }],
        items: vec![RemoteBotPlanItem { line: "Read mail".to_owned(), details: vec![], used: None, max: None }],
        expires_at: None,
        from: None,
    };
    let mut p2 = p1.clone();
    p2.status = "active".to_owned();
    let v1 = remote_bot_plan_view("bot_1", &p1);
    let v1_again = remote_bot_plan_view("bot_1", &p1);
    let v2 = remote_bot_plan_view("bot_1", &p2);
    assert_eq!(v1.revision, v1_again.revision);
    assert_ne!(v1.revision, v2.revision);
}

/// ts: a host's memory line and routine suggestion become this Mac's own transcript rows
#[test]
fn a_hosts_memory_line_and_routine_suggestion_become_this_macs_own_transcript_rows() {
    let mut w = base_wire();
    w.entries.push(RemoteBotSessionEntry::MemoryUpdate { id: "mem-1".to_owned(), created_at: None });
    w.entries.push(RemoteBotSessionEntry::RoutineProposal {
        id: "rp-1".to_owned(),
        proposal_id: "prop-1".to_owned(),
        name: "Morning brief".to_owned(),
        prompt: "Brief me".to_owned(),
        label: "Every day at 8 AM".to_owned(),
        status: "pending".to_owned(),
        routine_id: None,
        created_at: None,
    });
    let view = remote_bot_session_view(&w);
    let rows = bot_transcript_rows(&view.snapshot.entries, None, &BotTranscriptRowOptions::default());
    assert!(rows.iter().any(|r| matches!(r, BotTranscriptRow::MemoryUpdate { .. })));
    assert!(rows.iter().any(|r| matches!(r, BotTranscriptRow::RoutineProposal { .. })));
}

/// ts: Load older places the host's earlier page before what is shown, keeps it across a reconnect, and tells an older host apart
#[test]
fn load_older_places_the_hosts_earlier_page_before_what_is_shown_keeps_it_across_a_reconnect_and_tells_an_older_host_apart()
 {
    let mut w = wire_session(4, vec![msg("m3", "user", "Three"), msg("m4", "assistant", "Four")]);
    w.has_older = true;
    let opened = remote_bot_session_view(&w);
    assert_eq!(opened.older_cursor.as_deref(), Some("m3"));

    let loaded = with_older_remote_bot_entries(
        &opened,
        &page(vec![msg("m1", "user", "One"), msg("m2", "assistant", "Two")], false, None),
    );
    assert_eq!(
        loaded.snapshot.entries.iter().map(BotTranscriptEntry::id).collect::<Vec<_>>(),
        vec!["m1", "m2", "m3", "m4"]
    );
    assert!(!loaded.has_older);

    let carried = carry_older_remote_bot_entries(Some(&loaded), remote_bot_session_view(&w));
    assert_eq!(
        carried.snapshot.entries.iter().map(BotTranscriptEntry::id).collect::<Vec<_>>(),
        vec!["m1", "m2", "m3", "m4"]
    );
}

/// ts: a snapshot that rewrote loaded history replaces it, and a page asked for before the snapshot is never placed
#[test]
fn a_snapshot_that_rewrote_loaded_history_replaces_it_and_a_page_asked_for_before_the_snapshot_is_never_placed() {
    let mut w = wire_session(4, vec![msg("m3", "user", "Three")]);
    w.has_older = true;
    let loaded =
        with_older_remote_bot_entries(&remote_bot_session_view(&w), &page(vec![msg("m1", "user", "One")], false, None));
    let mut next_w = wire_session(10, vec![msg("m3", "user", "Three")]);
    next_w.epoch = "e2".to_owned();
    next_w.has_older = true;
    let after = carry_older_remote_bot_entries(Some(&loaded), remote_bot_session_view(&next_w));
    assert_eq!(after.snapshot.entries.len(), 1);
    // Old-epoch page is ignored.
    let ignored = with_older_remote_bot_entries(&after, &page(vec![msg("m1", "user", "One")], false, None));
    assert_eq!(ignored.snapshot.entries.len(), 1);
}

/// ts: loaded history longer than one page survives a same-epoch snapshot whole, and a rewrite in its oldest page still shows
#[test]
fn loaded_history_longer_than_one_page_survives_a_same_epoch_snapshot_whole_and_a_rewrite_in_its_oldest_page_still_shows()
 {
    let mut w = wire_session(4, vec![msg("m5", "user", "5")]);
    w.has_older = true;
    let v1 = with_older_remote_bot_entries(
        &remote_bot_session_view(&w),
        &page(vec![msg("m3", "user", "3"), msg("m4", "user", "4")], true, Some("m3")),
    );
    let v2 =
        with_older_remote_bot_entries(&v1, &page(vec![msg("m1", "user", "1"), msg("m2", "user", "2")], false, None));
    let carried = carry_older_remote_bot_entries(Some(&v2), remote_bot_session_view(&w));
    let reread = with_reread_older_remote_bot_entries(
        &carried,
        carried.older_loaded,
        true,
        Some("m5".to_owned()),
        Some(&[
            page(vec![msg("m3", "user", "3"), msg("m4", "user", "4")], true, Some("m3")),
            page(vec![msg("m1", "user", "1-edited"), msg("m2", "user", "2")], false, None),
        ]),
    );
    assert_eq!(reread.snapshot.entries.len(), 5);
    assert!(matches!(&reread.snapshot.entries[0], BotTranscriptEntry::User { text, .. } if text == "1-edited"));
}

/// ts: re-reading kept history from a newer host covers the same span, entries this Mac leaves out included, and no further
#[test]
fn re_reading_kept_history_from_a_newer_host_covers_the_same_span_entries_this_mac_leaves_out_included_and_no_further()
{
    let mut w = wire_session(4, vec![msg("m4", "user", "4")]);
    w.has_older = true;
    let p =
        page(vec![RemoteBotSessionEntry::Unshown { id: "u1".to_owned() }, msg("m2", "user", "2")], true, Some("u1"));
    let loaded = with_older_remote_bot_entries(&remote_bot_session_view(&w), &p);
    assert_eq!(loaded.older_host_span, 2);
    assert_eq!(loaded.older_cursor.as_deref(), Some("u1"));
}

/// ts: a same-epoch snapshot that starts inside the loaded history keeps what was shown, and adds nothing older
#[test]
fn a_same_epoch_snapshot_that_starts_inside_the_loaded_history_keeps_what_was_shown_and_adds_nothing_older() {
    let mut w = wire_session(4, vec![msg("m3", "user", "3"), msg("m4", "user", "4")]);
    w.has_older = true;
    let loaded = with_older_remote_bot_entries(
        &remote_bot_session_view(&w),
        &page(vec![msg("m2", "user", "2")], true, Some("m2")),
    );
    let carried = carry_older_remote_bot_entries(Some(&loaded), remote_bot_session_view(&w));
    let reread = with_reread_older_remote_bot_entries(
        &carried,
        carried.older_loaded,
        true,
        Some("m3".to_owned()),
        Some(&[page(vec![msg("m1", "user", "1"), msg("m2", "user", "2")], false, None)]),
    );
    assert_eq!(reread.snapshot.entries.iter().map(BotTranscriptEntry::id).collect::<Vec<_>>(), vec!["m2", "m3", "m4"]);
    assert!(reread.has_older);
}

/// ts: a shifted snapshot keeps every kept entry the host still has, however many unshown entries sit between them
#[test]
fn a_shifted_snapshot_keeps_every_kept_entry_the_host_still_has_however_many_unshown_entries_sit_between_them() {
    let mut w = wire_session(4, vec![msg("m5", "user", "5")]);
    w.has_older = true;
    let loaded = with_older_remote_bot_entries(
        &remote_bot_session_view(&w),
        &page(vec![msg("m2", "user", "2")], true, Some("m2")),
    );
    let carried = carry_older_remote_bot_entries(Some(&loaded), remote_bot_session_view(&w));
    let reread = with_reread_older_remote_bot_entries(
        &carried,
        carried.older_loaded,
        true,
        Some("m5".to_owned()),
        Some(&[page(
            vec![
                msg("m2", "user", "2"),
                RemoteBotSessionEntry::Unshown { id: "u1".to_owned() },
                RemoteBotSessionEntry::Unshown { id: "u2".to_owned() },
            ],
            true,
            Some("m2"),
        )]),
    );
    assert_eq!(reread.snapshot.entries.iter().map(BotTranscriptEntry::id).collect::<Vec<_>>(), vec!["m2", "m5"]);
}

/// ts: a rewrite that removed every kept entry asks the host about only a few of them
#[test]
fn a_rewrite_that_removed_every_kept_entry_asks_the_host_about_only_a_few_of_them() {
    let mut w = wire_session(4, vec![msg("m5", "user", "5")]);
    w.has_older = true;
    let loaded = with_older_remote_bot_entries(
        &remote_bot_session_view(&w),
        &page(vec![msg("m1", "user", "1")], true, Some("m1")),
    );
    let carried = carry_older_remote_bot_entries(Some(&loaded), remote_bot_session_view(&w));
    let dropped =
        with_reread_older_remote_bot_entries(&carried, carried.older_loaded, true, Some("m5".to_owned()), None);
    assert_eq!(dropped.snapshot.entries.iter().map(BotTranscriptEntry::id).collect::<Vec<_>>(), vec!["m5"]);
    assert_eq!(dropped.older_cursor.as_deref(), Some("m5"));
}

/// ts: running out of questions drops the loaded part rather than show a partial re-read as it
#[test]
fn running_out_of_questions_drops_the_loaded_part_rather_than_show_a_partial_re_read_as_it() {
    let mut w = wire_session(4, vec![msg("m5", "user", "5")]);
    w.has_older = true;
    let loaded = with_older_remote_bot_entries(
        &remote_bot_session_view(&w),
        &page(vec![msg("m1", "user", "1")], true, Some("m1")),
    );
    let carried = carry_older_remote_bot_entries(Some(&loaded), remote_bot_session_view(&w));
    let dropped =
        with_reread_older_remote_bot_entries(&carried, carried.older_loaded, true, Some("m5".to_owned()), Some(&[]));
    assert_eq!(dropped.snapshot.entries.len(), 1);
    assert!(dropped.has_older);
}

/// ts: a kept entry the host moved further back than the oldest is still read back
#[test]
fn a_kept_entry_the_host_moved_further_back_than_the_oldest_is_still_read_back() {
    let mut w = wire_session(4, vec![msg("m4", "user", "4")]);
    w.has_older = true;
    let loaded = with_older_remote_bot_entries(
        &remote_bot_session_view(&w),
        &page(vec![msg("m2", "user", "2"), msg("m3", "user", "3")], false, None),
    );
    let carried = carry_older_remote_bot_entries(Some(&loaded), remote_bot_session_view(&w));
    let reread = with_reread_older_remote_bot_entries(
        &carried,
        carried.older_loaded,
        true,
        Some("m4".to_owned()),
        Some(&[page(vec![msg("m3", "user", "3"), msg("m2", "user", "2")], false, None)]),
    );
    assert_eq!(reread.snapshot.entries.iter().map(BotTranscriptEntry::id).collect::<Vec<_>>(), vec!["m3", "m2", "m4"]);
}

/// ts: a host that reorders kept entries keeps every one the re-read finds, in the host's order
#[test]
fn a_host_that_reorders_kept_entries_keeps_every_one_the_re_read_finds_in_the_hosts_order() {
    let mut w = wire_session(4, vec![msg("m4", "user", "4")]);
    w.has_older = true;
    let loaded = with_older_remote_bot_entries(
        &remote_bot_session_view(&w),
        &page(vec![msg("m1", "user", "1"), msg("m2", "user", "2")], true, Some("m1")),
    );
    let carried = carry_older_remote_bot_entries(Some(&loaded), remote_bot_session_view(&w));
    let reread = with_reread_older_remote_bot_entries(
        &carried,
        carried.older_loaded,
        true,
        Some("m4".to_owned()),
        Some(&[page(vec![msg("m0", "user", "0"), msg("m2", "user", "2"), msg("m1", "user", "1")], true, Some("m0"))]),
    );
    assert_eq!(reread.snapshot.entries.iter().map(BotTranscriptEntry::id).collect::<Vec<_>>(), vec!["m2", "m1", "m4"]);
    assert_eq!(reread.older_cursor.as_deref(), Some("m2"));
}

/// ts: a page whose entries this Mac can't show still moves Load older past them
#[test]
fn a_page_whose_entries_this_mac_cant_show_still_moves_load_older_past_them() {
    let mut w = wire_session(4, vec![msg("m4", "user", "4")]);
    w.has_older = true;
    let opened = remote_bot_session_view(&w);
    let after = with_older_remote_bot_entries(
        &opened,
        &page(vec![RemoteBotSessionEntry::Unshown { id: "u1".to_owned() }], true, Some("u1")),
    );
    assert_eq!(after.snapshot.entries.len(), 1);
    assert!(after.has_older);
    assert_eq!(after.older_cursor.as_deref(), Some("u1"));
}
