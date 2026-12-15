//! port-of: renderer/components/bots/wake-up-chip.test.tsx

use aiden_feature_bots::wake_up_chip::{WakeUpChipHost, bot_wake_up_when, local_wall_ms, wake_up_chip};
use aiden_rune_test::Harness;
use rune::{Cx, El};

struct WakeHost {
    fire_at: i64,
    pending: Option<bool>,
    now: i64,
    zone: Option<&'static str>,
    cancelled: bool,
    has_cancel: bool,
    cancel_result: Result<(), String>,
}

impl WakeHost {
    fn new(fire_at: i64, pending: Option<bool>, now: i64) -> Self {
        Self { fire_at, pending, now, zone: None, cancelled: false, has_cancel: true, cancel_result: Ok(()) }
    }
}

impl WakeUpChipHost for WakeHost {
    fn wake_up_fire_at_ms(&self) -> i64 {
        self.fire_at
    }
    fn wake_up_pending(&self) -> Option<bool> {
        self.pending
    }
    fn wake_up_now_ms(&self) -> i64 {
        self.now
    }
    fn wake_up_zone(&self) -> Option<&str> {
        self.zone
    }
    fn wake_up_cancelled(&self) -> bool {
        self.cancelled
    }
    fn set_wake_up_cancelled(&mut self, cancelled: bool) {
        self.cancelled = cancelled;
    }
    fn wake_up_has_cancel(&self) -> bool {
        self.has_cancel
    }
    fn wake_up_cancel(&mut self) -> Result<(), String> {
        self.cancel_result.clone()
    }
}

fn view(host: &WakeHost, cx: &mut Cx<WakeHost>) -> El {
    wake_up_chip(host, cx)
}

fn text_of(host: WakeHost) -> (String, Harness<WakeHost>) {
    let h = Harness::mount(host, view, (560.0, 200.0), false);
    let texts: Vec<String> = h.elements().into_iter().filter_map(|e| e.text).collect();
    (texts.join(" "), h)
}

fn local_now() -> i64 {
    local_wall_ms(2026, 10, 28, 14, 0, None)
}

fn local_fire_at() -> i64 {
    local_wall_ms(2026, 10, 28, 15, 10, None)
}

/// ts: a waiting wake-up reads as one line with Cancel
#[test]
fn a_waiting_wake_up_reads_as_one_line_with_cancel() {
    let host = WakeHost::new(local_fire_at(), Some(true), local_now());
    let (text, h) = text_of(host);
    assert_eq!(text, "Wake-up at 3:10 PM · Cancel");
    assert!(h.by_role("button", "Cancel wake-up at 3:10 PM").is_some());
    assert_eq!(bot_wake_up_when(local_fire_at(), local_now(), None), "at 3:10 PM");
}

/// ts: Cancel shows only while the wake-up is known to be waiting and still ahead
#[test]
fn cancel_shows_only_while_the_wake_up_is_known_to_be_waiting_and_still_ahead() {
    let fire_at = local_fire_at();
    let now = local_now();
    let mut loading = WakeHost::new(fire_at, None, now);
    loading.zone = None;
    let mut fired = WakeHost::new(fire_at, Some(false), now);
    fired.zone = None;
    let mut due = WakeHost::new(fire_at, Some(true), fire_at);
    due.zone = None;
    let mut no_cancel = WakeHost::new(fire_at, Some(true), now);
    no_cancel.has_cancel = false;
    let cases = [
        ("still loading", loading),
        ("already fired or cancelled", fired),
        ("its minute has come", due),
        ("no way to cancel here", no_cancel),
    ];
    for (label, host) in cases {
        let (text, _h) = text_of(host);
        assert_eq!(text, "Wake-up at 3:10 PM", "{label}");
    }
}
