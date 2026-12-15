//! port-of: renderer/main/bots/bot-status-line.test.tsx

use aiden_feature_bots::Look;
use aiden_feature_bots::bot_activity::{BotChatActivityWording, BotLiveActivity, BotLiveActivityStep, BotToolPhase};
use aiden_feature_bots::bot_status_line::{
    BOT_STILL_GOING_TEXT, BOT_TAKING_LONGER_TEXT, BotStatusAnnouncerState, BotStatusLineProps, NowSecond, SecondClock,
    bot_status_announcer, bot_status_line,
};
use aiden_rune_test::Harness;
use rune::{Cx, El, col};

fn reading() -> BotLiveActivity {
    BotLiveActivity::new("reading", 1_000).with_step(BotLiveActivityStep {
        kind: BotToolPhase::Reading,
        label: "Reading".to_owned(),
        detail: Some("grocery-list.md".to_owned()),
    })
}

struct LineState {
    activity: BotLiveActivity,
    wording: BotChatActivityWording,
    now: i64,
    quiet_since: Option<i64>,
}

fn line_view(s: &LineState, _: &mut Cx<LineState>) -> El {
    let look = Look::fallback(false);
    let props =
        BotStatusLineProps { activity: &s.activity, wording: s.wording, now: s.now, quiet_since: s.quiet_since };
    col().child(bot_status_line(&props, &look.p, &look.t))
}

fn mount_line(activity: BotLiveActivity, wording: BotChatActivityWording, now: i64) -> Harness<LineState> {
    mount_line_quiet(activity, wording, now, None)
}

fn mount_line_quiet(
    activity: BotLiveActivity,
    wording: BotChatActivityWording,
    now: i64,
    quiet_since: Option<i64>,
) -> Harness<LineState> {
    Harness::mount(LineState { activity, wording, now, quiet_since }, line_view, (700.0, 300.0), false)
}

fn said<S: 'static>(h: &Harness<S>) -> Option<String> {
    let group = h
        .elements()
        .into_iter()
        .find(|e| {
            e.role == "group"
                && e.key.as_deref().is_some_and(|k| k == "bot-status-line" || k.ends_with("/bot-status-line"))
        })
        .expect("status group");
    group.label
}

fn texts<S: 'static>(h: &Harness<S>) -> Vec<String> {
    h.elements().into_iter().filter_map(|e| e.text).collect()
}

fn has_text<S: 'static>(h: &Harness<S>, needle: &str) -> bool {
    texts(h).iter().any(|t| t == needle)
}

fn has_text_containing<S: 'static>(h: &Harness<S>, needle: &str) -> bool {
    texts(h).iter().any(|t| t.contains(needle))
}

fn note_text<S: 'static>(h: &Harness<S>) -> Option<String> {
    h.elements().into_iter().find(|e| e.role == "note").and_then(|e| e.label.or(e.text))
}

fn mount_announcer(text: &str, now: i64) -> Harness<BotStatusAnnouncerState> {
    fn view(s: &BotStatusAnnouncerState, _: &mut Cx<BotStatusAnnouncerState>) -> El {
        let look = Look::fallback(false);
        col().child(bot_status_announcer(s, &look.p, &look.t))
    }
    Harness::mount(BotStatusAnnouncerState::new(text, now), view, (400.0, 120.0), false)
}

fn inside_path(all: &[rune::runtime::ElementInfo], mut index: usize, ancestor_path: &str) -> bool {
    loop {
        if all[index].path == ancestor_path || all[index].path.starts_with(&format!("{ancestor_path}/")) {
            return true;
        }
        match all[index].parent {
            Some(parent) => index = parent,
            None => return false,
        }
    }
}

fn status_text<S: 'static>(h: &Harness<S>) -> String {
    let all = h.elements();
    let region = all
        .iter()
        .find(|e| {
            e.role == "status"
                && e.key
                    .as_deref()
                    .is_some_and(|k| k == "bot-status-announcement" || k.ends_with("/bot-status-announcement"))
        })
        .expect("role status region");
    let mut out = String::new();
    for (index, element) in all.iter().enumerate() {
        if inside_path(&all, index, &region.path)
            && let Some(t) = &element.text
        {
            out.push_str(t);
        }
    }
    out
}

fn count_text<S: 'static>(h: &Harness<S>, target: &str) -> usize {
    h.elements().into_iter().filter(|e| e.text.as_deref() == Some(target)).count()
}

/// ts: the line says the phase with its step on the Mac, and only Thinking with Always Thinking
#[test]
fn the_line_says_the_phase_with_its_step_on_the_mac_and_only_thinking_with_always_thinking() {
    let follows = mount_line(reading(), BotChatActivityWording::Follows, 1_000);
    assert_eq!(said(&follows).as_deref(), Some("Reading, grocery-list.md"));
    let thinking = mount_line(reading(), BotChatActivityWording::Thinking, 1_000);
    assert_eq!(said(&thinking).as_deref(), Some("Thinking"));
    assert!(!has_text_containing(&thinking, "grocery-list.md"), "Always Thinking never peeks at the step");
}

/// ts: waiting keeps its word under Always Thinking, and an unknown phase reads as Working
#[test]
fn waiting_keeps_its_word_under_always_thinking_and_an_unknown_phase_reads_as_working() {
    let waiting = mount_line(BotLiveActivity::new("waiting", 0), BotChatActivityWording::Thinking, 0);
    assert_eq!(said(&waiting).as_deref(), Some("Waiting for you"));
    let browsing = mount_line(BotLiveActivity::new("browsing", 0), BotChatActivityWording::Follows, 0);
    assert_eq!(said(&browsing).as_deref(), Some("Working"));
}

/// ts: after 20 seconds the line shows elapsed time; after 2 minutes, a still-going note
#[test]
fn after_20_seconds_the_line_shows_elapsed_time_after_2_minutes_a_still_going_note() {
    let early = mount_line(reading(), BotChatActivityWording::Follows, 1_000 + 19_000);
    assert!(!has_text_containing(&early, "19s"), "no elapsed time before 20 seconds");
    let later = mount_line(reading(), BotChatActivityWording::Follows, 1_000 + 72_000);
    assert!(has_text(&later, "· 1m 12s"), "elapsed time shows after 20 seconds");
    assert!(later.all_by_role("note").is_empty(), "no still-going note before 2 minutes");
    let still_going = mount_line(reading(), BotChatActivityWording::Follows, 1_000 + 121_000);
    assert_eq!(still_going.all_by_role("note").len(), 1);
    assert!(has_text(&still_going, "Still going. I'll message you when it's done."));
}

/// ts: the still-going note is only for work in progress, not while it waits on you or stops
#[test]
fn the_still_going_note_is_only_for_work_in_progress_not_while_it_waits_on_you_or_stops() {
    let late = 1_000 + 121_000;
    let waiting = mount_line(BotLiveActivity::new("waiting", 1_000), BotChatActivityWording::Follows, late);
    assert_eq!(said(&waiting).as_deref(), Some("Waiting for you"));
    assert!(waiting.all_by_role("note").is_empty(), "waiting on the person");
    let stopping = mount_line(BotLiveActivity::new("stopping", 1_000), BotChatActivityWording::Thinking, late);
    assert_eq!(said(&stopping).as_deref(), Some("Stopping"));
    assert!(stopping.all_by_role("note").is_empty(), "already stopping");
}

/// ts: a turn quiet for 10 minutes says it is taking longer than usual, without asking anything
#[test]
fn a_turn_quiet_for_10_minutes_says_it_is_taking_longer_than_usual_without_asking_anything() {
    let minute = 60_000;
    // Long but moving: the last progress was a minute ago.
    let moving =
        mount_line_quiet(reading(), BotChatActivityWording::Follows, 1_000 + 30 * minute, Some(1_000 + 29 * minute));
    assert_eq!(note_text(&moving).as_deref(), Some(BOT_STILL_GOING_TEXT));
    // Nothing has moved for 10 minutes.
    let quiet =
        mount_line_quiet(reading(), BotChatActivityWording::Follows, 1_000 + 30 * minute, Some(1_000 + 20 * minute));
    assert_eq!(note_text(&quiet).as_deref(), Some(BOT_TAKING_LONGER_TEXT));
    assert!(quiet.all_by_role("button").is_empty(), "the line offers no action of its own");
    // Waiting on the person is never "taking longer".
    let waiting = mount_line_quiet(
        BotLiveActivity::new("waiting", 1_000),
        BotChatActivityWording::Follows,
        1_000 + 30 * minute,
        Some(1_000),
    );
    assert!(waiting.all_by_role("note").is_empty());
}

/// ts: the live region starts empty and fills after it mounts, so the first wording is announced
#[test]
fn the_live_region_starts_empty_and_fills_after_it_mounts_so_the_first_wording_is_announced() {
    struct Probe {
        announcer: BotStatusAnnouncerState,
    }
    fn view(s: &Probe, _: &mut Cx<Probe>) -> El {
        let look = Look::fallback(false);
        col().child(bot_status_announcer(&s.announcer, &look.p, &look.t))
    }
    let mut h = Harness::mount(
        Probe { announcer: BotStatusAnnouncerState::mount("Getting ready") },
        view,
        (400.0, 120.0),
        false,
    );
    assert_eq!(h.all_by_role("status").len(), 1, "the region is already mounted");
    assert_eq!(status_text(&h), "", "the first commit is empty");
    h.update(|s, _| {
        s.announcer.arm(4_000);
    });
    h.settle();
    assert_eq!(status_text(&h), "Getting ready");
}

/// ts: the announcement changes at most once every 2 seconds, and ends on the newest wording
#[test]
fn the_announcement_changes_at_most_once_every_2_seconds_and_ends_on_the_newest_wording() {
    let mut h = mount_announcer("Reading, grocery-list.md", 10_000);
    assert_eq!(status_text(&h), "Reading, grocery-list.md");

    h.update(|s, _| {
        s.tick(10_500);
        s.set_text("Searching the web", 10_500);
    });
    assert_eq!(status_text(&h), "Reading, grocery-list.md", "a change inside the gap waits");

    h.update(|s, _| {
        s.tick(11_000);
        s.set_text("Writing", 11_000);
    });
    assert_eq!(status_text(&h), "Reading, grocery-list.md", "still inside the gap");

    h.update(|s, _| {
        s.tick(12_000);
    });
    assert_eq!(status_text(&h), "Writing", "the gap passed: the newest wording wins, not the skipped one");
}

/// ts: a change after a quiet spell is announced at once
#[test]
fn a_change_after_a_quiet_spell_is_announced_at_once() {
    let mut h = mount_announcer("Reading, grocery-list.md", 10_000);
    h.update(|s, _| {
        s.tick(13_000);
        s.set_text("Writing", 13_000);
    });
    assert_eq!(status_text(&h), "Writing");
}

/// ts: hiding the line clears the region at once, and the gap still holds for what comes next
#[test]
fn hiding_the_line_clears_the_region_at_once_and_the_gap_still_holds_for_what_comes_next() {
    let mut h = mount_announcer("Reading, grocery-list.md", 10_000);
    h.update(|s, _| {
        s.tick(10_500);
        s.set_text("", 10_500);
    });
    assert_eq!(status_text(&h), "", "the words are streaming: nothing stale stays in the region");

    h.update(|s, _| {
        s.tick(11_000);
        s.set_text("Editing files", 11_000);
    });
    assert_eq!(status_text(&h), "", "inside the gap since the last announcement");
    h.update(|s, _| {
        s.tick(12_000);
    });
    assert_eq!(status_text(&h), "Editing files");
}

struct LabelSlot {
    fixed: Option<i64>,
    binding: Option<NowSecond>,
}

struct LabelsState {
    clock: SecondClock,
    now_ms: i64,
    labels: Vec<LabelSlot>,
    activity: BotLiveActivity,
}

impl LabelsState {
    fn new(now_ms: i64) -> Self {
        Self { clock: SecondClock::new(now_ms), now_ms, labels: Vec::new(), activity: reading() }
    }

    fn render_labels(&mut self, count: usize, fixed: bool) {
        while self.labels.len() > count {
            if let Some(mut slot) = self.labels.pop()
                && let Some(mut binding) = slot.binding.take()
            {
                binding.unmount(&mut self.clock);
            }
        }
        while self.labels.len() < count {
            let mut slot = LabelSlot { fixed: fixed.then_some(40_250), binding: None };
            if !fixed {
                slot.binding = Some(NowSecond::new(&mut self.clock, true, self.now_ms));
            }
            self.labels.push(slot);
        }
        if fixed {
            for slot in &mut self.labels {
                if let Some(mut binding) = slot.binding.take() {
                    binding.unmount(&mut self.clock);
                }
                slot.fixed = Some(40_250);
            }
        } else {
            for slot in &mut self.labels {
                if slot.fixed.take().is_some() {
                    slot.binding = Some(NowSecond::new(&mut self.clock, true, self.now_ms));
                } else if slot.binding.is_none() {
                    slot.binding = Some(NowSecond::new(&mut self.clock, true, self.now_ms));
                }
            }
        }
    }

    fn advance(&mut self, ms: i64) {
        self.now_ms += ms;
        self.clock.advance_to(self.now_ms);
    }

    fn unmount_all(&mut self) {
        for mut slot in self.labels.drain(..) {
            if let Some(mut binding) = slot.binding.take() {
                binding.unmount(&mut self.clock);
            }
        }
    }
}

fn labels_view(s: &LabelsState, _: &mut Cx<LabelsState>) -> El {
    let look = Look::fallback(false);
    let mut root = col().key("status-labels");
    for slot in &s.labels {
        let now = match slot.fixed {
            Some(fixed) => fixed,
            None => slot.binding.as_ref().map_or(s.now_ms, |binding| binding.now(&s.clock, None)),
        };
        let props = BotStatusLineProps {
            activity: &s.activity,
            wording: BotChatActivityWording::Thinking,
            now,
            quiet_since: None,
        };
        root = root.child(bot_status_line(&props, &look.p, &look.t));
    }
    root
}

/// ts: running labels share one second clock, stay current across staggered mounts, and stop it when unused
#[test]
fn running_labels_share_one_second_clock_stay_current_across_staggered_mounts_and_stop_it_when_unused() {
    let mut state = LabelsState::new(40_250);
    state.render_labels(1, false);
    let mut h = Harness::mount(state, labels_view, (800.0, 500.0), false);
    assert_eq!(h.state().clock.pending_timers(), 1);
    assert_eq!(count_text(&h, "· 39s"), 1);
    h.update(|s, _| s.advance(250));
    h.update(|s, _| s.render_labels(10, false));
    assert_eq!(h.state().clock.pending_timers(), 1, "new labels join the existing clock");
    assert_eq!(h.state().clock.scheduled_count(), 1, "staggered mounts do not reschedule its phase");
    h.update(|s, _| s.advance(500));
    assert_eq!(count_text(&h, "· 40s"), 10, "all labels tick on the same wall-clock second");
    assert_eq!(h.state().clock.pending_timers(), 1);
    h.update(|s, _| s.render_labels(2, false));
    assert_eq!(h.state().clock.pending_timers(), 1, "unmounting some labels keeps the clock for the others");
    h.update(|s, _| s.render_labels(2, true));
    assert_eq!(h.state().clock.pending_timers(), 0, "fixed previews never keep the clock alive");
    h.update(|s, _| s.advance(5_000));
    h.update(|s, _| s.render_labels(2, false));
    assert_eq!(count_text(&h, "· 45s"), 2, "resuming after idle refreshes the cached time immediately");
    assert_eq!(h.state().clock.pending_timers(), 1);
    h.update(|s, _| s.unmount_all());
    assert_eq!(h.state().clock.pending_timers(), 0, "the final unmount cancels the only timer");
}
