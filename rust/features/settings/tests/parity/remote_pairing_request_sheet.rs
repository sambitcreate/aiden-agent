//! port-of: renderer/components/remote-pairing-request-sheet.test.tsx

use std::collections::HashSet;

use aiden_feature_settings::Look;
use aiden_feature_settings::remote_access::{
    RemotePairingRequestPrompt, accept_connection_requests_field, format_pairing_match_code, next_pairing_request,
    pairing_request_seconds_left, pairing_request_sheet_body, parse_iso_timestamp_ms,
};
use aiden_rune_test::Harness;
use rune::{Cx, El, col};

use crate::{a11y_node, has_text, states};

fn now_ms() -> i64 {
    parse_iso_timestamp_ms("2026-10-03T12:00:00.000Z").expect("valid NOW timestamp")
}

fn iso_offset(base_ms: i64, offset_ms: i64) -> String {
    let total_ms = base_ms + offset_ms;
    let secs = total_ms.div_euclid(1_000);
    let ms = total_ms.rem_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z")
}

fn prompt(request_id: &str) -> RemotePairingRequestPrompt {
    RemotePairingRequestPrompt {
        request_id: request_id.to_owned(),
        device_name: "Travel MacBook".to_owned(),
        device_type: "mac".to_owned(),
        transport: "lan".to_owned(),
        match_code: "042917".to_owned(),
        expires_at: iso_offset(now_ms(), 90_000),
        approving: false,
    }
}

/// ts: the match code is grouped for reading aloud without changing its digits
#[test]
fn the_match_code_is_grouped_for_reading_aloud_without_changing_its_digits() {
    assert_eq!(format_pairing_match_code("042917"), "042 917");
    assert_eq!(format_pairing_match_code("042917").replace(' ', ""), "042917");
    assert_eq!(format_pairing_match_code("12345"), "12345");
}

/// ts: the sheet offers the oldest unanswered live request and counts the rest
#[test]
fn the_sheet_offers_the_oldest_unanswered_live_request_and_counts_the_rest() {
    let now = now_ms();
    let mut expired = prompt("pairreq_expired");
    expired.expires_at = iso_offset(now, -1);
    let prompts = vec![prompt("pairreq_first"), expired, prompt("pairreq_second"), prompt("pairreq_third")];

    let fresh = next_pairing_request(&prompts, &HashSet::new(), now, None);
    assert_eq!(fresh.current.as_ref().map(|p| p.request_id.as_str()), Some("pairreq_first"));
    assert_eq!(fresh.waiting, 2);

    let answered: HashSet<String> = ["pairreq_first".to_owned()].into_iter().collect();
    let after_answer = next_pairing_request(&prompts, &answered, now, None);
    assert_eq!(after_answer.current.as_ref().map(|p| p.request_id.as_str()), Some("pairreq_second"));
    assert_eq!(after_answer.waiting, 1);

    // Once its countdown runs out, a request is never offered for a decision.
    let later = next_pairing_request(&prompts, &HashSet::new(), now + 90_000, None);
    assert_eq!(later.current, None);
    assert_eq!(later.waiting, 0);
    assert_eq!(pairing_request_seconds_left("not a date", now), 0);
    assert_eq!(pairing_request_seconds_left(&iso_offset(now, 1_500), now), 2);
}

/// ts: a request stays on screen and alone shows as busy until its answer settles
#[test]
fn a_request_stays_on_screen_and_alone_shows_as_busy_until_its_answer_settles() {
    let now = now_ms();
    let prompts = vec![prompt("pairreq_first"), prompt("pairreq_second")];

    let settling = next_pairing_request(&prompts, &HashSet::new(), now, Some("pairreq_first"));
    assert_eq!(settling.current.as_ref().map(|p| p.request_id.as_str()), Some("pairreq_first"));
    assert!(settling.busy);
    assert_eq!(settling.waiting, 1);

    // Its countdown running out mid-answer does not swap in the next request.
    let late_settle = next_pairing_request(&prompts, &HashSet::new(), now + 90_000, Some("pairreq_first"));
    assert_eq!(late_settle.current.as_ref().map(|p| p.request_id.as_str()), Some("pairreq_first"));
    assert_eq!(late_settle.waiting, 0);

    // Once settled, the next request is offered and is not shown as busy.
    let answered: HashSet<String> = ["pairreq_first".to_owned()].into_iter().collect();
    let next = next_pairing_request(&prompts, &answered, now, None);
    assert_eq!(next.current.as_ref().map(|p| p.request_id.as_str()), Some("pairreq_second"));
    assert!(!next.busy);

    // A request the host is still approving shows as busy even without a local answer.
    let mut approving = prompt("pairreq_third");
    approving.approving = true;
    let host_approving = next_pairing_request(&[approving], &HashSet::new(), now, None);
    assert!(host_approving.busy);

    // A pending answer for a request the host no longer lists falls back to the queue.
    let gone = next_pairing_request(&[prompt("pairreq_second")], &HashSet::new(), now, Some("pairreq_first"));
    assert_eq!(gone.current.as_ref().map(|p| p.request_id.as_str()), Some("pairreq_second"));
    assert!(!gone.busy);
}

/// ts: the approval sheet shows the code to compare, where the request came from and its deadline
#[test]
fn the_approval_sheet_shows_the_code_to_compare_where_the_request_came_from_and_its_deadline() {
    struct SheetState {
        prompt: RemotePairingRequestPrompt,
        seconds_left: i64,
        waiting: usize,
    }
    fn view(s: &SheetState, _cx: &mut Cx<SheetState>) -> El {
        let look = Look::fallback(false);
        col().w_full().fill(look.p.window_base).padding(24.0).child(pairing_request_sheet_body(
            &s.prompt,
            s.seconds_left,
            s.waiting,
            &look,
        ))
    }

    let mut linux_ts = prompt("pairreq_first");
    linux_ts.device_type = "linux".to_owned();
    linux_ts.transport = "tailscale".to_owned();
    let h = Harness::mount(SheetState { prompt: linux_ts, seconds_left: 75, waiting: 2 }, view, (600.0, 400.0), false);
    let code_node = h.by_key("pairing-request-match-code").expect("match code element");
    assert_eq!(code_node.name(), Some("Match code 0 4 2 9 1 7"));
    assert!(has_text(&h, "042 917"));
    assert!(has_text(&h, "Linux · Tailscale"));
    let timer_node = a11y_node(&h, "pairing-request-timer").expect("timer element");
    assert_eq!(timer_node.get("role").and_then(serde_json::Value::as_str), Some("timer"));
    assert!(has_text(&h, "Expires in 1:15"));
    assert!(has_text(&h, "2 more requests are waiting."));

    let single = Harness::mount(
        SheetState { prompt: prompt("pairreq_first"), seconds_left: 9, waiting: 0 },
        view,
        (600.0, 400.0),
        false,
    );
    assert!(has_text(&single, "Mac · Same network"));
    assert!(has_text(&single, "Expires in 0:09"));
    assert!(!has_text(&single, "more request"));
}

/// ts: the connection request toggle reflects the saved choice and locks while saving
#[test]
fn the_connection_request_toggle_reflects_the_saved_choice_and_locks_while_saving() {
    struct FieldState {
        accept: bool,
        host_label: &'static str,
        busy: bool,
        disabled: bool,
    }
    fn view(s: &FieldState, _cx: &mut Cx<FieldState>) -> El {
        let look = Look::fallback(false);
        col().w_full().fill(look.p.window_base).padding(24.0).child(accept_connection_requests_field(
            s.accept,
            s.host_label,
            s.busy,
            s.disabled,
            |_st: &mut FieldState, _next| {},
            &look,
        ))
    }

    let on = Harness::mount(
        FieldState { accept: true, host_label: "Mac", busy: false, disabled: false },
        view,
        (700.0, 200.0),
        false,
    );
    let sw = on.by_key("remote-accept-connection-requests").expect("switch");
    assert_eq!(
        a11y_node(&on, "remote-accept-connection-requests")
            .and_then(|n| n.get("role").and_then(serde_json::Value::as_str).map(str::to_owned))
            .as_deref(),
        Some("switch")
    );
    assert_eq!(sw.name(), Some("Accept connection requests"));
    let on_states = states(&on, "remote-accept-connection-requests");
    assert!(on_states.iter().any(|s| s == "checked"), "expected checked: {on_states:?}");
    assert!(!on_states.iter().any(|s| s == "disabled"), "expected enabled: {on_states:?}");
    assert!(has_text(&on, "ask to control this Mac"));

    let saving = Harness::mount(
        FieldState { accept: false, host_label: "computer", busy: true, disabled: true },
        view,
        (700.0, 200.0),
        false,
    );
    let saving_states = states(&saving, "remote-accept-connection-requests");
    assert!(!saving_states.iter().any(|s| s == "checked"), "expected unchecked: {saving_states:?}");
    assert!(saving_states.iter().any(|s| s == "disabled"), "expected disabled: {saving_states:?}");
    assert!(has_text(&saving, "ask to control this computer"));
}

/// Rust-only (`remote-pairing-request-sheet.tsx:82-88`, `font-mono … tracking-[0.18em]`): the code
/// to compare is one even row of digits, wider than the same digits in the sheet's own type.
#[test]
fn the_match_code_is_set_wide_in_even_digits() {
    let sheet = |code: &str| {
        let shown = RemotePairingRequestPrompt { match_code: code.to_owned(), ..prompt("pairreq_wide") };
        let view = |s: &RemotePairingRequestPrompt, _: &mut Cx<RemotePairingRequestPrompt>| {
            col().w_full().child(pairing_request_sheet_body(s, 75, 0, &Look::fallback(false)))
        };
        let h = Harness::mount(shown, view, (600.0, 400.0), false);
        h.by_key("pairing-request-match-code").expect("the code").info.rect
    };
    let (ones, eights) = (sheet("111111"), sheet("888888"));
    assert!((ones[2] - eights[2]).abs() < 0.5, "every digit takes the same room: {ones:?} {eights:?}");
    assert!(ones[2] > ones[3] * 4.0, "and stands apart from the next: {ones:?}");
}
