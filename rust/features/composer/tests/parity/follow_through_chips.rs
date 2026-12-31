//! port-of: renderer/components/follow-through-chips.test.tsx
//!
//! The chip cases, against the Rune `FollowThroughChipList` mounted alone in a `bar` (as React's
//! `data-testid="bar"`) over a fake host that records each `chats:followThrough*` call. The host
//! answers the time phrase with a fixed clock reading (the phrasing itself is
//! `botWakeUpWhen`, ported in aiden-github); `onChanged` is the host's re-read after a call lands.
//! The notice card cases run in aiden-feature-transcript's parity suite (same `port-of`).

use std::collections::HashMap;

use aiden_feature_composer::{
    FOLLOW_THROUGH_CHECK_BACK_CHIP_KEY, FollowThroughChipsHost, FollowThroughChipsState, JobOutputView,
    follow_through_chips, follow_through_went_online,
};
use aiden_rune_test::Harness;
use aiden_shared::follow_through::{
    BackgroundJobSummaryView, ChatFollowThroughV1, CheckBackView, PullRequestFollowView, empty_chat_follow_through,
};
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};
use rune::{Cx, El, Tx, row};

const NOW: f64 = 1_765_000_000_000.0;
const JOBS_POPOVER: &str = "follow-through-jobs-popover";
const FOLLOWS_POPOVER: &str = "follow-through-follows-popover";
const CHECK_BACKS_POPOVER: &str = "follow-through-check-backs-popover";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    StopJob { job_id: String },
    StopFollow { host: String, repository: String, number: u64 },
    Nudge { chat_id: Option<String> },
    JobOutput { job_id: String },
    CancelCheckBack { id: String },
}

struct FakeHost {
    state: Option<ChatFollowThroughV1>,
    ui: FollowThroughChipsState,
    now: f64,
    outputs: HashMap<String, JobOutputView>,
    calls: Vec<Call>,
    opened: Vec<String>,
    changed: usize,
    stopping: Option<String>,
}

impl FakeHost {
    fn new(state: Option<ChatFollowThroughV1>) -> Self {
        Self {
            state,
            ui: FollowThroughChipsState::default(),
            now: NOW,
            outputs: HashMap::new(),
            calls: Vec::new(),
            opened: Vec::new(),
            changed: 0,
            stopping: None,
        }
    }

    fn chat_id(&self) -> String {
        self.state.as_ref().map_or_else(|| "chat-1".to_owned(), |s| s.chat_id.clone())
    }
}

impl FollowThroughChipsHost for FakeHost {
    fn follow_through(&self) -> Option<&ChatFollowThroughV1> {
        self.state.as_ref()
    }

    fn follow_through_chips_state(&self) -> &FollowThroughChipsState {
        &self.ui
    }

    fn follow_through_chips_state_mut(&mut self) -> &mut FollowThroughChipsState {
        &mut self.ui
    }

    fn follow_through_now(&self) -> f64 {
        self.now
    }

    /// A fixed reading of the clock: "at H:MM AM/PM", "tomorrow at …" a day or more ahead.
    fn check_back_when(&self, fire_at: f64, now: f64) -> String {
        let minutes = ((fire_at / 60_000.0).floor() as i64).rem_euclid(24 * 60);
        let (hour, minute) = (minutes / 60, minutes % 60);
        let clock = format!(
            "{}:{minute:02} {}",
            if hour % 12 == 0 { 12 } else { hour % 12 },
            if hour < 12 { "AM" } else { "PM" }
        );
        if fire_at - now >= 86_400_000.0 { format!("tomorrow at {clock}") } else { format!("at {clock}") }
    }

    fn background_job_output(&self, job_id: &str) -> JobOutputView {
        self.outputs.get(job_id).cloned().unwrap_or(JobOutputView::Loading)
    }

    fn read_background_job_output(&mut self, job_id: &str, _tx: &mut Tx) {
        self.calls.push(Call::JobOutput { job_id: job_id.to_owned() });
        self.outputs.insert(
            job_id.to_owned(),
            JobOutputView::Text { output: "VITE ready on http://localhost:5173\n".to_owned(), truncated: false },
        );
    }

    fn stop_background_job(&mut self, job_id: &str, _tx: &mut Tx) {
        self.calls.push(Call::StopJob { job_id: job_id.to_owned() });
        self.changed += 1;
    }

    fn background_job_stopping(&self, job_id: &str) -> bool {
        self.stopping.as_deref() == Some(job_id)
    }

    fn stop_following_pull_request(&mut self, follow: &PullRequestFollowView, _tx: &mut Tx) {
        self.calls.push(Call::StopFollow {
            host: follow.host.clone(),
            repository: follow.repository.clone(),
            number: follow.number,
        });
        self.changed += 1;
    }

    fn nudge_followed_pull_requests(&mut self, _tx: &mut Tx) {
        let chat_id = self.chat_id();
        self.calls.push(Call::Nudge { chat_id: Some(chat_id) });
    }

    fn nudge_all_followed_pull_requests(&mut self, _tx: &mut Tx) {
        self.calls.push(Call::Nudge { chat_id: None });
    }

    /// Held: the test answers it with `release` or `fail`.
    fn cancel_check_back(&mut self, id: &str, _tx: &mut Tx) {
        self.calls.push(Call::CancelCheckBack { id: id.to_owned() });
    }

    fn open_follow_through_link(&mut self, url: &str, _workspace_id: Option<&str>, _tx: &mut Tx) {
        self.opened.push(url.to_owned());
    }
}

fn render(host: &FakeHost, _cx: &mut Cx<FakeHost>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 12.0);
    let mut bar = row().key("bar").px(12.0).pt(420.0).pb(12.0);
    if let Some(chips) = follow_through_chips(host, &p, &t) {
        bar = bar.child(chips);
    }
    bar
}

fn mount(state: Option<ChatFollowThroughV1>) -> Harness<FakeHost> {
    let mut h = Harness::mount(FakeHost::new(state), render, (900.0, 600.0), false);
    h.settle();
    h
}

fn job(id: &str) -> BackgroundJobSummaryView {
    BackgroundJobSummaryView {
        id: id.to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        command: "npm run dev".to_owned(),
        description: Some("Run the dev server".to_owned()),
        state: "running".to_owned(),
        started_at: NOW - 125_000.0,
        ended_at: None,
        exit_code: None,
        signal: None,
        end_reason: None,
        output_bytes: 120,
        ports: None,
        origin: None,
    }
}

fn follow() -> PullRequestFollowView {
    PullRequestFollowView {
        host: "github.com".to_owned(),
        repository: "acme/app".to_owned(),
        number: 42,
        url: "https://github.com/acme/app/pull/42".to_owned(),
        title: Some("Add export".to_owned()),
        started_at: NOW - 60_000.0,
        started_by: "agent".to_owned(),
        state: "following".to_owned(),
        status: Some("1 check failing".to_owned()),
        notices_sent: 1,
        ended_at: None,
        ended_reason: None,
        last_checked_at: None,
        problem: None,
    }
}

fn check_back(id: &str, minutes: f64, note: &str) -> CheckBackView {
    CheckBackView { id: id.to_owned(), fire_at: NOW + minutes * 60_000.0, note: note.to_owned(), set_at: NOW }
}

fn with(f: impl FnOnce(&mut ChatFollowThroughV1)) -> Option<ChatFollowThroughV1> {
    let mut state = empty_chat_follow_through("chat-1");
    f(&mut state);
    Some(state)
}

/// `screen.getByRole("button", { name })`, clicked.
fn click(h: &mut Harness<FakeHost>, name: &str) {
    let node = h.by_role("button", name).unwrap_or_else(|| panic!("no button {name:?}"));
    h.click_node(&node);
    h.settle();
}

/// `within(dialog).getAllByRole("button", { name })[index]`, clicked.
fn click_in(h: &mut Harness<FakeHost>, dialog: &str, name: &str, index: usize) {
    let buttons = buttons_in(h, dialog, name);
    let node = buttons.get(index).unwrap_or_else(|| panic!("no button {name:?} #{index} in {dialog}")).clone();
    h.click_node(&node);
    h.settle();
}

fn buttons_in(h: &Harness<FakeHost>, dialog: &str, name: &str) -> Vec<aiden_rune_test::Node> {
    let dialog = h.by_key(dialog).unwrap_or_else(|| panic!("no dialog {dialog}"));
    let prefix = format!("{}/", dialog.info.path);
    h.all_by_role("button").into_iter().filter(|n| n.info.path.starts_with(&prefix) && n.name() == Some(name)).collect()
}

/// `screen.findByRole("dialog", { name })`: its key, once it shows with that name.
fn dialog(h: &Harness<FakeHost>, key: &str, name: &str) -> &'static str {
    let node = h.by_role("dialog", name).unwrap_or_else(|| panic!("no dialog {name:?}"));
    assert!(node.key().ends_with(key), "{} is {key}", node.key());
    match key {
        JOBS_POPOVER => JOBS_POPOVER,
        FOLLOWS_POPOVER => FOLLOWS_POPOVER,
        _ => CHECK_BACKS_POPOVER,
    }
}

fn texts_in(h: &Harness<FakeHost>, key: &str) -> Vec<String> {
    crate::subtree_texts(h, key)
}

/// `screen.getByTestId("bar").childElementCount`.
fn bar_children(h: &Harness<FakeHost>) -> usize {
    let bar = h.by_key("bar").expect("the bar");
    let prefix = format!("{}/", bar.info.path);
    h.elements().into_iter().filter(|e| !e.inert && e.path.starts_with(&prefix)).count()
}

/// ts: nothing shows while nothing is running, followed or checked
#[test]
fn nothing_shows_while_nothing_is_running_followed_or_checked() {
    let h = mount(with(|s| {
        s.jobs =
            vec![BackgroundJobSummaryView { state: "exited".to_owned(), exit_code: Some(0), ..job("job_1a2b3c4d") }];
        s.pull_requests = vec![PullRequestFollowView {
            state: "ended".to_owned(),
            ended_reason: Some("merged".to_owned()),
            ..follow()
        }];
    }));
    assert_eq!(bar_children(&h), 0);
    let h = mount(None);
    assert_eq!(bar_children(&h), 0);
}

/// ts: the jobs chip counts running jobs and its list shows output and stops a job
#[test]
fn the_jobs_chip_counts_running_jobs_and_its_list_shows_output_and_stops_a_job() {
    let mut h = mount(with(|s| {
        s.jobs = vec![
            job("job_1a2b3c4d"),
            BackgroundJobSummaryView {
                description: None,
                command: "npm test -- --watch".to_owned(),
                started_at: NOW - 5_000.0,
                ..job("job_5e6f7a8b")
            },
            BackgroundJobSummaryView {
                description: Some("Build the app".to_owned()),
                state: "failed".to_owned(),
                exit_code: Some(1),
                ended_at: Some(NOW),
                ..job("job_00000001")
            },
        ];
    }));
    click(&mut h, "2 background jobs running");
    let dialog = dialog(&h, JOBS_POPOVER, "Background jobs");
    let texts = texts_in(&h, dialog);
    assert!(texts.iter().any(|t| t == "Run the dev server"));
    assert!(texts.iter().any(|t| t == "npm test -- --watch"), "a job without a label shows its command");
    assert!(texts.iter().any(|t| t == "Running for 2m"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Failed with code 1"));
    assert_eq!(buttons_in(&h, dialog, "Stop").len(), 2, "only running jobs can be stopped");

    click_in(&mut h, dialog, "Output", 0);
    assert!(texts_in(&h, dialog).iter().any(|t| t.contains("VITE ready on http://localhost:5173")));

    click_in(&mut h, dialog, "Stop", 0);
    assert_eq!(h.state().changed, 1);
    assert_eq!(
        h.state().calls.iter().find(|c| matches!(c, Call::StopJob { .. })),
        Some(&Call::StopJob { job_id: "job_1a2b3c4d".to_owned() })
    );
}

/// ts: a running job lists the addresses it serves and opens one; a finished job lists none
#[test]
fn a_running_job_lists_the_addresses_it_serves_and_opens_one_a_finished_job_lists_none() {
    let mut h = mount(with(|s| {
        s.jobs = vec![
            BackgroundJobSummaryView { ports: Some(vec![5173, 24678]), ..job("job_1a2b3c4d") },
            BackgroundJobSummaryView {
                description: Some("Old server".to_owned()),
                state: "stopped".to_owned(),
                end_reason: Some("person".to_owned()),
                ended_at: Some(NOW),
                ports: Some(vec![3000]),
                ..job("job_00000002")
            },
        ];
    }));
    click(&mut h, "1 background job running");
    let dialog = dialog(&h, JOBS_POPOVER, "Background jobs");
    assert_eq!(buttons_in(&h, dialog, "Open localhost:24678").len(), 1);
    assert!(buttons_in(&h, dialog, "Open localhost:3000").is_empty());
    click_in(&mut h, dialog, "Open localhost:5173", 0);
    assert_eq!(h.state().opened, vec!["http://localhost:5173"]);
}

/// ts: a server a command left running reads as ended, never as failed, once it stops
#[test]
fn a_server_a_command_left_running_reads_as_ended_never_as_failed_once_it_stops() {
    let mut h = mount(with(|s| {
        s.jobs = vec![
            job("job_1a2b3c4d"),
            BackgroundJobSummaryView {
                origin: Some("command".to_owned()),
                description: Some("Start the API".to_owned()),
                state: "exited".to_owned(),
                ended_at: Some(NOW),
                ..job("job_00000003")
            },
        ];
    }));
    click(&mut h, "1 background job running");
    let dialog = dialog(&h, JOBS_POPOVER, "Background jobs");
    let texts = texts_in(&h, dialog);
    assert!(texts.iter().any(|t| t == "Ended"));
    assert!(!texts.iter().any(|t| t.contains("Failed")), "{texts:?}");
}

/// ts: a job Aiden stopped after the chat went quiet says so; one the person stopped reads as stopped
#[test]
fn a_job_aiden_stopped_after_the_chat_went_quiet_says_so_one_the_person_stopped_reads_as_stopped() {
    let mut h = mount(with(|s| {
        s.jobs = vec![
            job("job_1a2b3c4d"),
            BackgroundJobSummaryView {
                description: Some("Run the preview".to_owned()),
                state: "stopped".to_owned(),
                end_reason: Some("chat-settled".to_owned()),
                ended_at: Some(NOW),
                ..job("job_00000004")
            },
            BackgroundJobSummaryView {
                description: Some("Run the old server".to_owned()),
                state: "stopped".to_owned(),
                end_reason: Some("person".to_owned()),
                ended_at: Some(NOW),
                ..job("job_00000005")
            },
        ];
    }));
    click(&mut h, "1 background job running");
    let dialog = dialog(&h, JOBS_POPOVER, "Background jobs");
    let texts = texts_in(&h, dialog);
    assert!(texts.iter().any(|t| t == "Stopped after the chat went quiet"));
    assert!(texts.iter().any(|t| t == "Stopped"));
    assert_eq!(buttons_in(&h, dialog, "Stop").len(), 1, "a stopped job cannot be stopped again");
}

/// ts: a job's running time is current when its list opens, not when the chip appeared
#[test]
fn a_job_s_running_time_is_current_when_its_list_opens_not_when_the_chip_appeared() {
    let mut h = mount(with(|s| s.jobs = vec![BackgroundJobSummaryView { started_at: NOW, ..job("job_1a2b3c4d") }]));
    h.update(|s, _| s.now = NOW + 125_000.0);
    click(&mut h, "1 background job running");
    let dialog = dialog(&h, JOBS_POPOVER, "Background jobs");
    assert!(texts_in(&h, dialog).iter().any(|t| t == "Running for 2m"));
}

/// ts: the follow chip names the pull request, opens it, and stops following
#[test]
fn the_follow_chip_names_the_pull_request_opens_it_and_stops_following() {
    let mut h = mount(with(|s| {
        s.pull_requests = vec![
            follow(),
            PullRequestFollowView {
                number: 7,
                state: "ended".to_owned(),
                ended_reason: Some("merged".to_owned()),
                title: Some("Old".to_owned()),
                ..follow()
            },
        ];
    }));
    let nudges = |h: &Harness<FakeHost>| -> Vec<Option<String>> {
        h.state()
            .calls
            .iter()
            .filter_map(|c| match c {
                Call::Nudge { chat_id } => Some(chat_id.clone()),
                _ => None,
            })
            .collect()
    };
    h.update(follow_through_went_online);
    assert_eq!(nudges(&h), vec![None], "coming back online asks every follow to look again");
    click(&mut h, "Following pull request 42");
    let dialog = dialog(&h, FOLLOWS_POPOVER, "Followed pull requests");
    assert_eq!(
        nudges(&h).last(),
        Some(&Some("chat-1".to_owned())),
        "opening the list asks this chat's follows to look again"
    );
    let texts = texts_in(&h, dialog);
    assert!(texts.iter().any(|t| t == "1 check failing · 1 update sent"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Merged"));
    assert!(texts.iter().any(|t| {
        t.contains("Only comments from people who can write to the repository and from review bots reach the agent")
    }));
    click_in(&mut h, dialog, "Open pull request 42", 0);
    assert_eq!(h.state().opened, vec!["https://github.com/acme/app/pull/42"]);
    assert_eq!(buttons_in(&h, dialog, "Stop").len(), 1);
    click_in(&mut h, dialog, "Stop", 0);
    assert_eq!(h.state().changed, 1);
    assert_eq!(
        h.state().calls.iter().find(|c| matches!(c, Call::StopFollow { .. })),
        Some(&Call::StopFollow { host: "github.com".to_owned(), repository: "acme/app".to_owned(), number: 42 })
    );
}

fn is_clock_phrase(when: &str) -> bool {
    let rest = when.strip_prefix("tomorrow at ").or_else(|| when.strip_prefix("at ")).unwrap_or("");
    let Some((clock, meridiem)) = rest.split_once(' ') else { return false };
    let Some((hour, minute)) = clock.split_once(':') else { return false };
    matches!(meridiem, "AM" | "PM")
        && (1..=2).contains(&hour.len())
        && hour.chars().all(|c| c.is_ascii_digit())
        && minute.len() == 2
        && minute.chars().all(|c| c.is_ascii_digit())
}

/// ts: the check-back chip names the next time, lists each note and cancels one at once
#[test]
fn the_check_back_chip_names_the_next_time_lists_each_note_and_cancels_one_at_once() {
    let mut h = mount(with(|s| {
        s.check_backs = vec![
            check_back("cb_1", 20.0, "See whether the deploy finished"),
            check_back("cb_2", 90.0, "Read the nightly report"),
        ];
    }));
    let chip = h.by_key(FOLLOW_THROUGH_CHECK_BACK_CHIP_KEY).expect("the check-back chip");
    let name = chip.info.label.clone().expect("aria-label");
    let when = name.strip_prefix("2 check-backs pending, next ").unwrap_or_else(|| panic!("{name}"));
    assert!(is_clock_phrase(when), "{name}");
    let shown = crate::subtree_texts(&h, FOLLOW_THROUGH_CHECK_BACK_CHIP_KEY).join("");
    let shown_when = shown.strip_prefix("Checking back ").and_then(|s| s.strip_suffix(" +1")).unwrap_or("");
    assert!(is_clock_phrase(shown_when), "{shown}");

    h.click_node(&chip);
    h.settle();
    let dialog = dialog(&h, CHECK_BACKS_POPOVER, "Check-backs");
    let texts = texts_in(&h, dialog);
    assert!(texts.iter().any(|t| t == "See whether the deploy finished"));
    assert!(texts.iter().any(|t| t == "Read the nightly report"));
    let cancels: Vec<_> = h
        .all_by_role("button")
        .into_iter()
        .filter(|n| n.name().is_some_and(|name| name.starts_with("Cancel check-back")))
        .collect();
    h.click_node(&cancels[0]);
    h.settle();
    // Gone before the cancel answers.
    assert!(!texts_in(&h, dialog).iter().any(|t| t == "See whether the deploy finished"));
    assert_eq!(
        h.state().calls.iter().find(|c| matches!(c, Call::CancelCheckBack { .. })),
        Some(&Call::CancelCheckBack { id: "cb_1".to_owned() })
    );
    // `release()`: the cancel lands and the list is read again.
    h.update(|s, _| {
        if let Some(state) = s.state.as_mut() {
            state.check_backs.retain(|c| c.id != "cb_1");
        }
        s.ui.cancelling.remove("cb_1");
        s.changed += 1;
    });
    h.settle();
    assert_eq!(h.state().changed, 1);
}

/// ts: a check-back whose cancel fails comes back
#[test]
fn a_check_back_whose_cancel_fails_comes_back() {
    let mut h = mount(with(|s| s.check_backs = vec![check_back("cb_1", 20.0, "See whether the deploy finished")]));
    let chip_named = |h: &Harness<FakeHost>| {
        h.all_by_role("button").into_iter().any(|n| n.name().is_some_and(|name| name.starts_with("Checking back")))
    };
    let chip = h.by_key(FOLLOW_THROUGH_CHECK_BACK_CHIP_KEY).expect("the check-back chip");
    assert!(chip_named(&h));
    h.click_node(&chip);
    h.settle();
    let dialog = dialog(&h, CHECK_BACKS_POPOVER, "Check-backs");
    let cancel = h
        .all_by_role("button")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name.starts_with("Cancel check-back")))
        .unwrap_or_else(|| panic!("no Cancel check-back in {dialog}"));
    h.click_node(&cancel);
    h.settle();
    assert!(!chip_named(&h), "the only check-back is hidden while its cancel is in flight");
    // `fail(new Error(...))`: the host clears the pending cancel (FollowThroughChipsHost contract).
    h.update(|s, _| {
        s.ui.cancelling.remove("cb_1");
    });
    h.settle();
    assert!(chip_named(&h), "the check-back comes back");
}

/// Rust-only: a program gets seconds to end after Stop, and the row says so meanwhile. main's Stop
/// stays pressable and says nothing.
#[test]
fn a_job_that_was_asked_to_stop_is_shown_as_stopping() {
    let mut h = mount(with(|s| s.jobs = vec![job("job_00000000")]));
    click(&mut h, "1 background job running");
    h.update(|s, _| s.stopping = Some("job_00000000".to_owned()));
    h.settle();
    let dialog = dialog(&h, JOBS_POPOVER, "Background jobs");
    assert!(buttons_in(&h, dialog, "Stop").is_empty());
    assert_eq!(buttons_in(&h, dialog, "Stopping…").len(), 1);
    click_in(&mut h, dialog, "Stopping…", 0);
    assert_eq!(h.state().calls, []);
}
