//! port-of: renderer/lib/remote-bot-seen.test.ts

use aiden_shared::bots::bot_live::BotTranscriptEntry;
use aiden_shared::bots::remote_bot_seen::{
    REMOTE_BOT_SEEN_LIMIT, RemoteBotListedRow, RemoteBotSeen, is_remote_bot_unread, parse_remote_bot_seen,
    remote_bot_shown_reply_at, serialize_remote_bot_seen, with_remote_bot_host_listed, with_remote_bot_seen,
};
use aiden_shared::bots::routine_schedule::parse_utc_iso_ms;
use indexmap::IndexMap;

const HOUR: i64 = 3_600_000;

fn now() -> i64 {
    parse_utc_iso_ms("2026-11-24T09:00:00.000Z").expect("now")
}

fn listed(replies: &[Option<i64>]) -> Vec<RemoteBotListedRow> {
    replies
        .iter()
        .map(|last| RemoteBotListedRow {
            last_reply_at: *last,
            preview: Some("Release moved to Friday".into()),
            summarized: true,
        })
        .collect()
}

fn empty(count: usize) -> Vec<RemoteBotListedRow> {
    (0..count).map(|_| RemoteBotListedRow { summarized: true, ..Default::default() }).collect()
}

fn raw_row(last_reply_at: Option<i64>) -> RemoteBotListedRow {
    RemoteBotListedRow { last_reply_at, ..Default::default() }
}

/// ts: a paired Mac's Bot reads unread only for a reply newer than the last one shown here, or than its host's first listing
#[test]
fn a_paired_macs_bot_reads_unread_only_for_a_reply_newer_than_the_last_one_shown_here_or_than_its_hosts_first_listing()
{
    let now = now();
    let mut seen = parse_remote_bot_seen(None);
    assert!(
        !is_remote_bot_unread(&seen, "host", "bot", Some(now)),
        "nothing to compare with before the host is listed"
    );
    seen = with_remote_bot_host_listed(&seen, "host", &listed(&[Some(now - 5_000), None, Some(now)]));
    assert!(!is_remote_bot_unread(&seen, "host", "bot", None), "no reply time, no dot");
    assert!(
        !is_remote_bot_unread(&seen, "host", "bot", Some(now - 5_000)),
        "a reply from before the first listing is not new"
    );
    assert!(is_remote_bot_unread(&seen, "host", "bot", Some(now + 500)));
    assert_eq!(
        with_remote_bot_host_listed(&seen, "host", &listed(&[Some(now + 9_000)])),
        seen,
        "a host's baseline is set once"
    );
    let shown = with_remote_bot_seen(&seen, "host/bot", Some(now + 500));
    assert!(!is_remote_bot_unread(&shown, "host", "bot", Some(now + 500)));
    assert!(is_remote_bot_unread(&shown, "host", "bot", Some(now + 600)));
    assert!(!is_remote_bot_unread(&shown, "other", "bot", Some(now + 500)), "each host has its own baseline");
    assert_eq!(with_remote_bot_seen(&shown, "host/bot", Some(now + 200)), shown, "the seen time never moves back");
    assert_eq!(
        with_remote_bot_host_listed(&seen, "quiet", &[]),
        seen,
        "a host with no Bots listed yet sets no baseline"
    );
}

/// ts: a host whose Bots hadn't replied when first listed shows a dot for their first reply, also after a reload
#[test]
fn a_host_whose_bots_hadnt_replied_when_first_listed_shows_a_dot_for_their_first_reply_also_after_a_reload() {
    let now = now();
    // Bots with no message at all: the host still says it read their summaries.
    let mut seen = with_remote_bot_host_listed(&parse_remote_bot_seen(None), "quiet", &empty(2));
    assert_eq!(seen.host_since.get("quiet"), Some(&0));
    // The next feed update brings the first reply; listing again must not swallow it.
    seen = with_remote_bot_host_listed(&seen, "quiet", &listed(&[Some(now)]));
    assert!(is_remote_bot_unread(&seen, "quiet", "bot", Some(now)));
    // Also when the person's first message came before the reply.
    let asked = with_remote_bot_host_listed(&parse_remote_bot_seen(None), "quiet", &listed(&[None, None]));
    assert!(is_remote_bot_unread(
        &with_remote_bot_host_listed(&asked, "quiet", &listed(&[Some(now)])),
        "quiet",
        "bot",
        Some(now)
    ));
    let reloaded = parse_remote_bot_seen(Some(&serialize_remote_bot_seen(&seen)));
    assert!(is_remote_bot_unread(
        &with_remote_bot_host_listed(&reloaded, "quiet", &listed(&[Some(now)])),
        "quiet",
        "bot",
        Some(now)
    ));
    assert!(!is_remote_bot_unread(&with_remote_bot_seen(&reloaded, "quiet/bot", Some(now)), "quiet", "bot", Some(now)));
}

/// ts: a host older than revision 66 sets no baseline, so its earlier replies start read once it upgrades
#[test]
fn a_host_older_than_revision_66_sets_no_baseline_so_its_earlier_replies_start_read_once_it_upgrades() {
    let now = now();
    // An older host marks no row summarized, sends no preview, and sends reply times only for
    // Bots whose chat is open there.
    let old = with_remote_bot_host_listed(
        &parse_remote_bot_seen(None),
        "host",
        &[raw_row(Some(now - 9 * HOUR)), raw_row(None), raw_row(None)],
    );
    assert!(old.host_since.is_empty());
    assert!(
        with_remote_bot_host_listed(&old, "host", &[raw_row(None), raw_row(None)]).host_since.is_empty(),
        "nor do its Bots with no reply"
    );
    let preview_only = RemoteBotListedRow { last_reply_at: Some(now), preview: Some("Hi".into()), summarized: false };
    assert!(
        with_remote_bot_host_listed(&old, "host", &[preview_only]).host_since.is_empty(),
        "a preview alone is not a summarized row"
    );
    assert!(!is_remote_bot_unread(&old, "host", "closed", Some(now - HOUR)));
    // After the upgrade every Bot's newest reply arrives at once; none of them is new.
    let upgraded = with_remote_bot_host_listed(
        &old,
        "host",
        &listed(&[Some(now - 9 * HOUR), Some(now - HOUR), Some(now - 2 * HOUR)]),
    );
    for (bot_id, at) in [("open", now - 9 * HOUR), ("closed", now - HOUR), ("other", now - 2 * HOUR)] {
        assert!(!is_remote_bot_unread(&upgraded, "host", bot_id, Some(at)), "{bot_id}");
    }
    assert!(is_remote_bot_unread(&upgraded, "host", "closed", Some(now)), "the next reply shows a dot");
}

/// ts: a listing where one Bot's summary failed sets no baseline, so that Bot's earlier reply starts read once it is read
#[test]
fn a_listing_where_one_bots_summary_failed_sets_no_baseline_so_that_bots_earlier_reply_starts_read_once_it_is_read() {
    let now = now();
    // The host read Scout's summary but not Planner's; Planner replied an hour ago.
    let mut partial_rows = listed(&[Some(now - 2 * HOUR)]);
    partial_rows.push(raw_row(None));
    let partial = with_remote_bot_host_listed(&parse_remote_bot_seen(None), "host", &partial_rows);
    assert!(partial.host_since.is_empty());
    // The next refresh reads Planner too.
    let complete = with_remote_bot_host_listed(&partial, "host", &listed(&[Some(now - 2 * HOUR), Some(now - HOUR)]));
    assert_eq!(complete.host_since.get("host"), Some(&(now - HOUR)));
    assert!(
        !is_remote_bot_unread(&complete, "host", "planner", Some(now - HOUR)),
        "Planner's earlier reply is not new"
    );
    assert!(is_remote_bot_unread(&complete, "host", "planner", Some(now)), "its next reply is");
}

/// ts: a host whose clock is an hour ahead or behind this Mac still starts read and shows its next reply
#[test]
fn a_host_whose_clock_is_an_hour_ahead_or_behind_this_mac_still_starts_read_and_shows_its_next_reply() {
    let now = now();
    for skew in [HOUR, -HOUR] {
        let host_now = now + skew;
        let first = with_remote_bot_host_listed(
            &parse_remote_bot_seen(None),
            "host",
            &listed(&[Some(host_now - 60_000), Some(host_now - 120_000)]),
        );
        assert!(
            !is_remote_bot_unread(&first, "host", "scout", Some(host_now - 60_000)),
            "skew {skew}: the reply already there is read"
        );
        assert!(
            !is_remote_bot_unread(&first, "host", "planner", Some(host_now - 120_000)),
            "skew {skew}: so is an older one"
        );
        assert!(
            is_remote_bot_unread(&first, "host", "scout", Some(host_now + 1_000)),
            "skew {skew}: the next reply shows a dot"
        );
        assert!(
            is_remote_bot_unread(&first, "host", "newbot", Some(host_now + 1_000)),
            "skew {skew}: so does a new Bot's first reply"
        );
    }
}

fn user(id: &str, at: i64) -> BotTranscriptEntry {
    BotTranscriptEntry::User { id: id.into(), text: "Hi".into(), image_count: 0, at: Some(at) }
}

fn reply(id: &str, at: i64) -> BotTranscriptEntry {
    BotTranscriptEntry::Assistant { id: id.into(), text: "Hello".into(), at: Some(at) }
}

/// ts: only a reply the remote chat shows counts as seen
#[test]
fn only_a_reply_the_remote_chat_shows_counts_as_seen() {
    let now = now();
    assert_eq!(remote_bot_shown_reply_at(None, Some(now)), None, "nothing read yet, nothing seen");
    assert_eq!(remote_bot_shown_reply_at(Some(&[]), Some(now)), None);
    let older = [user("u1", now - 3_000), reply("a1", now - 2_000)];
    assert_eq!(
        remote_bot_shown_reply_at(Some(&older), Some(now)),
        Some(now - 2_000),
        "an older snapshot shows only its own newest reply"
    );
    let with_new = [user("u1", now - 3_000), reply("a1", now - 2_000), reply("a2", now)];
    assert_eq!(
        remote_bot_shown_reply_at(Some(&with_new), Some(now)),
        Some(now),
        "the feed's reply once the chat shows it"
    );
    let with_later_user = [user("u1", now - 3_000), reply("a1", now - 2_000), reply("a2", now), user("u2", now + 10)];
    assert_eq!(
        remote_bot_shown_reply_at(Some(&with_later_user), Some(now)),
        Some(now),
        "a later message does not claim more than the feed's reply"
    );
    assert_eq!(remote_bot_shown_reply_at(Some(&[user("u1", now)]), None), None, "no reply shown, none seen");
}

/// ts: the record survives a reload and refuses what it can't trust
#[test]
fn the_record_survives_a_reload_and_refuses_what_it_cant_trust() {
    let now = now();
    let first = with_remote_bot_host_listed(&parse_remote_bot_seen(None), "host", &listed(&[Some(now)]));
    let shown = with_remote_bot_seen(&first, "host/bot", Some(now + 1));
    assert_eq!(parse_remote_bot_seen(Some(&serialize_remote_bot_seen(&shown))), shown);
    for raw in ["not json", "[]", r#"{"version":1,"since":10,"seenReplyAt":{"host/bot":5}}"#] {
        assert_eq!(parse_remote_bot_seen(Some(raw)), RemoteBotSeen::default(), "{raw}");
    }
    let odd = parse_remote_bot_seen(Some(
        r#"{"version":2,"hostSince":{"h":"x","g":4,"z":0,"n":-1},"seenReplyAt":{"a":-1,"b":"x","c":7,"d":0}}"#,
    ));
    let mut host_since = IndexMap::new();
    host_since.insert("g".to_owned(), 4);
    host_since.insert("z".to_owned(), 0);
    let mut seen_reply_at = IndexMap::new();
    seen_reply_at.insert("c".to_owned(), 7);
    assert_eq!(odd, RemoteBotSeen { host_since, seen_reply_at });
    let mut many = parse_remote_bot_seen(None);
    for index in 1..=REMOTE_BOT_SEEN_LIMIT + 5 {
        many = with_remote_bot_seen(&many, &format!("h/{index}"), Some(index as i64 + 10));
    }
    assert_eq!(many.seen_reply_at.len(), REMOTE_BOT_SEEN_LIMIT, "only the newest are kept");
    assert_eq!(many.seen_reply_at.get("h/1"), None);
}
