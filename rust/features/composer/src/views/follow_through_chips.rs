//! The composer context bar's follow-through chips (`renderer/components/follow-through-chips.tsx`).
//!
//! What a chat has going on after an answer: background jobs (`"2 in background"`), followed pull
//! requests (`"Following #12"`) and the agent's check-backs (`"Checking back at 3:10 PM"`). Each
//! opens a small popover with its state and a Stop or Cancel action. The chips show only while
//! [`has_active_follow_through`] holds (`useComposerContextChips` `followThrough`).

use std::collections::HashSet;

use aiden_icons::lucide;
use aiden_shared::follow_through::{
    BackgroundJobSummaryView, ChatFollowThroughV1, CheckBackView, MAX_COMMENT_ONLY_FOLLOW_UPDATES,
    PullRequestFollowView, has_active_follow_through,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{Align, El, Icon, Key, ScrollSpec, Side, Tx, col, el, icon, row, text};

pub const FOLLOW_THROUGH_JOBS_CHIP_KEY: &str = "follow-through-jobs-chip";
pub const FOLLOW_THROUGH_FOLLOW_CHIP_KEY: &str = "follow-through-follow-chip";
pub const FOLLOW_THROUGH_CHECK_BACK_CHIP_KEY: &str = "follow-through-check-back-chip";

/// Which chip's popover is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowThroughPopover {
    Jobs,
    Follows,
    CheckBacks,
}

/// A job's output as the popover shows it (`chats:followThroughJobOutput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobOutputView {
    /// Not read yet.
    Loading,
    /// `"This job's output is no longer available."`
    Unavailable,
    Text {
        output: String,
        truncated: bool,
    },
}

#[derive(Debug, Clone, Default)]
pub struct FollowThroughChipsState {
    pub open: Option<FollowThroughPopover>,
    /// Jobs whose Output section is unfolded.
    pub outputs_shown: HashSet<String>,
    /// Check-backs hidden at once while their cancel is in flight (they come back if it fails).
    pub cancelling: HashSet<String>,
}

pub trait FollowThroughChipsHost: Sized {
    /// The open chat's follow-through (`chats:followThrough`), `None` before it is read.
    fn follow_through(&self) -> Option<&ChatFollowThroughV1>;
    fn follow_through_chips_state(&self) -> &FollowThroughChipsState;
    fn follow_through_chips_state_mut(&mut self) -> &mut FollowThroughChipsState;
    /// `Date.now()` in epoch milliseconds.
    fn follow_through_now(&self) -> f64;
    /// `checkBackWhen(fireAt, now)` in the person's time zone: "at 3:10 PM", "tomorrow at 9:00 AM".
    fn check_back_when(&self, fire_at: f64, now: f64) -> String;
    /// The last read of a job's output (`backgroundJobOutput`, refetched every 4 s while shown).
    fn background_job_output(&self, job_id: &str) -> JobOutputView;
    /// The Output section of `job_id` was unfolded: read it now.
    fn read_background_job_output(&mut self, job_id: &str, tx: &mut Tx);
    /// `chats:followThroughStopJob`. The host answers later: the program gets seconds to end.
    fn stop_background_job(&mut self, job_id: &str, tx: &mut Tx);
    /// `job_id` was asked to stop and still runs.
    fn background_job_stopping(&self, job_id: &str) -> bool;
    /// `chats:followThroughStopFollow`.
    fn stop_following_pull_request(&mut self, follow: &PullRequestFollowView, tx: &mut Tx);
    /// `chats:followThroughNudgePullRequests` for this chat (opening the list).
    fn nudge_followed_pull_requests(&mut self, tx: &mut Tx);
    /// `chats:followThroughNudgePullRequests` with no chat: every follow reads again soon
    /// (`nudgeAll("ambient")`).
    fn nudge_all_followed_pull_requests(&mut self, tx: &mut Tx);
    /// `chats:followThroughCancelCheckBack`; on failure the host clears `cancelling` for `id`.
    fn cancel_check_back(&mut self, id: &str, tx: &mut Tx);
    /// `openLink(url, { workspaceId })` through the link opener.
    fn open_follow_through_link(&mut self, url: &str, workspace_id: Option<&str>, tx: &mut Tx);
}

fn elapsed(from: f64, to: f64) -> String {
    let seconds = ((to - from) / 1000.0).round().max(0.0) as i64;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    format!("{}h {}m", minutes / 60, minutes % 60)
}

/// `backgroundJobLabel`: the agent's label, else the command.
pub fn background_job_label(job: &BackgroundJobSummaryView) -> &str {
    job.description.as_deref().map(str::trim).filter(|d| !d.is_empty()).unwrap_or(&job.command)
}

/// `backgroundJobPortUrl`.
pub fn background_job_port_url(port: u16) -> String {
    format!("http://localhost:{port}")
}

/// `backgroundJobStatus(job, now)`.
pub fn background_job_status(job: &BackgroundJobSummaryView, now: f64) -> String {
    match job.state.as_str() {
        "running" => format!("Running for {}", elapsed(job.started_at, now)),
        "stopped" => match job.end_reason.as_deref() {
            Some("output-limit") => "Stopped: too much output".to_owned(),
            Some("chat-settled") => "Stopped after the chat went quiet".to_owned(),
            _ => "Stopped".to_owned(),
        },
        _ if job.origin.as_deref() == Some("command") => "Ended".to_owned(),
        _ => match job.signal.as_deref().filter(|s| !s.is_empty()) {
            Some(signal) => format!("Ended by {signal}"),
            None if job.exit_code == Some(0) => "Finished".to_owned(),
            None => format!(
                "Failed with code {}",
                job.exit_code.map_or_else(|| "unknown".to_owned(), |code| code.to_string())
            ),
        },
    }
}

fn follow_end_label(reason: &str) -> String {
    match reason {
        "merged" => "Merged".to_owned(),
        "closed" => "Closed".to_owned(),
        "quiet" => "Stopped: nothing new for two weeks".to_owned(),
        "failing" => "Stopped: checks kept failing for an hour".to_owned(),
        "notice-limit" => "Stopped after 10 updates".to_owned(),
        "comment-limit" => format!("Stopped after {MAX_COMMENT_ONLY_FOLLOW_UPDATES} comment-only updates in a row"),
        "agent" => "Stopped by the agent".to_owned(),
        "access-changed" => "Stopped: folder access changed".to_owned(),
        "unavailable" => "Stopped: GitHub could not find it".to_owned(),
        _ => "Stopped".to_owned(),
    }
}

/// `pullRequestFollowStatus(follow)`.
pub fn pull_request_follow_status(follow: &PullRequestFollowView) -> String {
    if follow.state == "ended" {
        return follow.ended_reason.as_deref().map_or_else(|| "Stopped".to_owned(), follow_end_label);
    }
    let updates = if follow.notices_sent == 1 { "update" } else { "updates" };
    format!(
        "{} · {} {updates} sent",
        follow.status.as_deref().unwrap_or("Waiting for the first read"),
        follow.notices_sent
    )
}

/// `checkBackChipLabel(checkBacks, now)`: "Checking back at 3:10 PM", and how many more wait.
pub fn check_back_chip_label(check_backs: &[&CheckBackView], when: impl Fn(f64) -> String) -> String {
    let Some(first) = check_backs.first() else { return String::new() };
    let more = check_backs.len() - 1;
    let more = if more > 0 { format!(" +{more}") } else { String::new() };
    format!("Checking back {}{more}", when(first.fire_at))
}

/// `ChipTrigger`: a transparent small button, `h-7 gap-1.5 px-2 text-secondary`, its icon in
/// green or red when a tone is given, the label capped at 12rem.
struct ChipTrigger {
    key: &'static str,
    glyph: &'static Icon,
    label: String,
    aria_label: String,
    tone: Option<Tone>,
    which: FollowThroughPopover,
}

fn chip_trigger<H: FollowThroughChipsHost + 'static>(chip: ChipTrigger, p: &Pal, t: &Type) -> El {
    let ChipTrigger { key, glyph, label, aria_label, tone, which } = chip;
    let icon_color = tone.map_or(p.text2, |tone| p.status(tone).ink);
    let content = row()
        .items_center()
        .gap(6.0)
        .min_w(0.0)
        .child(icon(glyph, 16.0).color(icon_color).a11y_hidden())
        .child(text(label.clone()).font(t.button).color(p.text2).max_w(192.0).truncate());
    Button::<H>::new(key, label)
        .variant(Variant::Transparent)
        .size(Size::Small)
        .padding(8.0)
        .tint(p.text2)
        .aria_label(aria_label)
        .content(content)
        .on_press(move |s: &mut H, tx| {
            let st = s.follow_through_chips_state_mut();
            let opening = st.open != Some(which);
            st.open = opening.then_some(which);
            // Opening the list is a good moment to look again: the person wants news.
            if opening && which == FollowThroughPopover::Follows {
                s.nudge_followed_pull_requests(tx);
            }
        })
        .build(p, t)
}

/// A popover's fixed text: its key, the chip it anchors to, its dialog label, heading and footer.
struct PopoverShell {
    key: &'static str,
    anchor: &'static str,
    label: &'static str,
    heading: &'static str,
    footer: &'static str,
}

fn popover_shell<H: FollowThroughChipsHost + 'static>(shell: PopoverShell, list: El, p: &Pal, t: &Type) -> El {
    let PopoverShell { key, anchor, label, heading, footer } = shell;
    let mut pop = col()
        .key(key)
        .role("dialog")
        .label(label)
        .w(352.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .anchored(anchor, Side::Top, Align::Start, 6.0)
        .raise()
        .on_key(|s: &mut H, ev, _| {
            if ev.key == Key::Escape {
                s.follow_through_chips_state_mut().open = None;
                return true;
            }
            false
        })
        .child(row().px(12.0).pt(10.0).pb(4.0).child(text(heading).role("heading").font(t.small_strong).color(p.text2)))
        .child(list)
        .child(el().h(1.0).w_full().fill(p.separator))
        .child(row().px(12.0).py(8.0).child(text(footer).font(t.small).color(p.text3).wrap().grow(1.0).min_w(0.0)));
    for shadow in p.elevation.popover.iter().map(aiden_ui::pal::to_shadow) {
        pop = pop.box_shadow(shadow);
    }
    pop
}

fn small_button<H: FollowThroughChipsHost + 'static>(key: String, label: &str) -> Button<H> {
    Button::<H>::new(key, label).variant(Variant::Transparent).size(Size::Small).padding(8.0)
}

fn job_row<H: FollowThroughChipsHost + 'static>(
    host: &H,
    job: &BackgroundJobSummaryView,
    now: f64,
    p: &Pal,
    t: &Type,
) -> El {
    let running = job.state == "running";
    let ports: &[u16] = if running { job.ports.as_deref().unwrap_or(&[]) } else { &[] };
    let shown = host.follow_through_chips_state().outputs_shown.contains(&job.id);
    let dot = match job.state.as_str() {
        "running" => p.accent,
        "exited" => p.status(Tone::Green).ink,
        "failed" => p.status(Tone::Red).ink,
        _ => p.text4,
    };
    let mut info = col()
        .grow(1.0)
        .min_w(0.0)
        .child(text(background_job_label(job).to_owned()).font(t.small_strong).color(p.text).truncate())
        .child(text(background_job_status(job, now)).font(t.small).color(p.text3).truncate());
    if !ports.is_empty() {
        let mut links = row().ml(-6.0).mt(2.0).gap(4.0).flex_wrap();
        for &port in ports {
            let url = background_job_port_url(port);
            let workspace = job.workspace_id.clone();
            let content = row()
                .items_center()
                .gap(4.0)
                .child(text(format!("localhost:{port}")).font(t.mini.mono()).color(p.accent_text))
                .child(icon(&lucide::EXTERNAL_LINK, 12.0).color(p.accent_text).a11y_hidden());
            links = links.child(
                small_button::<H>(format!("follow-through-job-port-{}-{port}", job.id), &format!("localhost:{port}"))
                    .padding(6.0)
                    .aria_label(format!("Open localhost:{port}"))
                    .content(content)
                    .on_press(move |s: &mut H, tx| {
                        let workspace = (!workspace.is_empty()).then_some(workspace.as_str());
                        s.open_follow_through_link(&url, workspace, tx);
                    })
                    .build(p, t),
            );
        }
        info = info.child(links);
    }
    let output_id = job.id.clone();
    let toggle = small_button::<H>(format!("follow-through-job-output-{}", job.id), "Output")
        .gap(4.0)
        .trailing_icon(if shown { &lucide::CHEVRON_UP } else { &lucide::CHEVRON_DOWN })
        .icon_size(14.0)
        .expanded(shown)
        .on_press(move |s: &mut H, tx| {
            let st = s.follow_through_chips_state_mut();
            if !st.outputs_shown.remove(&output_id) {
                st.outputs_shown.insert(output_id.clone());
                s.read_background_job_output(&output_id, tx);
            }
        })
        .build(p, t);
    let mut line = row()
        .key(format!("follow-through-job-{}", job.id))
        .min_w(0.0)
        .gap(8.0)
        .radius(RADII.control)
        .px(8.0)
        .py(6.0)
        .child({
            let dot = el().w(6.0).h(6.0).radius(3.0).fill(dot).a11y_hidden();
            if ports.is_empty() { dot } else { dot.mt(7.0) }
        })
        .child(info)
        .child(toggle);
    line = if ports.is_empty() { line.items_center() } else { line.items_start() };
    if running {
        let stop_id = job.id.clone();
        let stopping = host.background_job_stopping(&job.id);
        line = line.child(
            small_button::<H>(
                format!("follow-through-job-stop-{}", job.id),
                if stopping { "Stopping…" } else { "Stop" },
            )
            .disabled(stopping)
            .on_press(move |s: &mut H, tx| s.stop_background_job(&stop_id, tx))
            .build(p, t),
        );
    }
    let mut item = col().role("listitem").child(line);
    if shown {
        item = item.child(match host.background_job_output(&job.id) {
            JobOutputView::Loading => el(),
            JobOutputView::Unavailable => row()
                .px(8.0)
                .py(4.0)
                .child(text("This job's output is no longer available.").font(t.small).color(p.text3)),
            JobOutputView::Text { output, truncated } => {
                let body = output.trim_end();
                let body = if body.is_empty() { "No output yet." } else { body };
                let body = if truncated { format!("…\n{body}") } else { body.to_owned() };
                col()
                    .key(format!("follow-through-job-output-text-{}", job.id))
                    .mx(8.0)
                    .mb(4.0)
                    .max_h(192.0)
                    .scroll(ScrollSpec::default())
                    .radius(RADII.control)
                    .fill(p.well)
                    .px(8.0)
                    .py(6.0)
                    .child(text(body).font(t.mini.mono()).color(p.text2).wrap())
            }
        });
    }
    item
}

fn jobs_popover<H: FollowThroughChipsHost + 'static>(host: &H, state: &ChatFollowThroughV1, p: &Pal, t: &Type) -> El {
    let now = host.follow_through_now();
    let mut list =
        col().key("follow-through-jobs-list").role("list").px(6.0).pb(8.0).max_h(320.0).scroll(ScrollSpec::default());
    for job in &state.jobs {
        list = list.child(job_row(host, job, now, p, t));
    }
    popover_shell::<H>(
        PopoverShell {
            key: "follow-through-jobs-popover",
            anchor: FOLLOW_THROUGH_JOBS_CHIP_KEY,
            label: "Background jobs",
            heading: "Background jobs",
            footer: "Jobs stop when you quit Aiden or turn off folder access.",
        },
        list,
        p,
        t,
    )
}

fn follows_popover<H: FollowThroughChipsHost + 'static>(state: &ChatFollowThroughV1, p: &Pal, t: &Type) -> El {
    let mut list = col().key("follow-through-follows-list").role("list").px(6.0).pb(8.0).max_h(320.0);
    for follow in &state.pull_requests {
        let key = format!("{}-{}-{}", follow.host, follow.repository.replace('/', "-"), follow.number);
        let mut info = col()
            .grow(1.0)
            .min_w(0.0)
            .child(
                text(format!("#{} {}", follow.number, follow.title.as_deref().unwrap_or(&follow.repository)))
                    .font(t.small_strong)
                    .color(p.text)
                    .truncate(),
            )
            .child(text(pull_request_follow_status(follow)).font(t.small).color(p.text3).truncate());
        if let Some(problem) = follow.problem.as_deref().filter(|_| follow.state == "following") {
            info = info.child(text(problem.to_owned()).font(t.small).color(p.text3).truncate());
        }
        let url = follow.url.clone();
        let mut item = row()
            .key(format!("follow-through-follow-{key}"))
            .role("listitem")
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .radius(RADII.control)
            .px(8.0)
            .py(6.0)
            .child(info)
            .child(
                small_button::<H>(format!("follow-through-follow-open-{key}"), "Open")
                    .icon(&lucide::EXTERNAL_LINK)
                    .icon_only()
                    .aria_label(format!("Open pull request {}", follow.number))
                    .on_press(move |s: &mut H, tx| s.open_follow_through_link(&url, None, tx))
                    .build(p, t),
            );
        if follow.state == "following" {
            let target = follow.clone();
            item = item.child(
                small_button::<H>(format!("follow-through-follow-stop-{key}"), "Stop")
                    .on_press(move |s: &mut H, tx| s.stop_following_pull_request(&target, tx))
                    .build(p, t),
            );
        }
        list = list.child(item);
    }
    popover_shell::<H>(
        PopoverShell {
            key: "follow-through-follows-popover",
            anchor: FOLLOW_THROUGH_FOLLOW_CHIP_KEY,
            label: "Followed pull requests",
            heading: "Following",
            footer: "Only comments from people who can write to the repository and from review bots reach the agent.",
        },
        list,
        p,
        t,
    )
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().collect::<String>() + chars.as_str())
}

fn check_backs_popover<H: FollowThroughChipsHost + 'static>(
    host: &H,
    visible: &[&CheckBackView],
    p: &Pal,
    t: &Type,
) -> El {
    let now = host.follow_through_now();
    let mut list = col()
        .key("follow-through-check-backs-list")
        .role("list")
        .px(6.0)
        .pb(8.0)
        .max_h(320.0)
        .scroll(ScrollSpec::default());
    for check_back in visible {
        let when = host.check_back_when(check_back.fire_at, now);
        let id = check_back.id.clone();
        list = list.child(
            row()
                .key(format!("follow-through-check-back-{}", check_back.id))
                .role("listitem")
                .min_w(0.0)
                .items_start()
                .gap(8.0)
                .radius(RADII.control)
                .px(8.0)
                .py(6.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(capitalize(&when)).font(t.small_strong).color(p.text).truncate())
                        .child(text(check_back.note.clone()).font(t.small).color(p.text3).wrap().max_lines(2)),
                )
                .child(
                    small_button::<H>(format!("follow-through-check-back-cancel-{}", check_back.id), "Cancel")
                        .aria_label(format!("Cancel check-back {when}"))
                        .on_press(move |s: &mut H, tx| {
                            // Hide a cancelled row at once; it comes back if the cancel fails.
                            s.follow_through_chips_state_mut().cancelling.insert(id.clone());
                            s.cancel_check_back(&id, tx);
                        })
                        .build(p, t),
                ),
        );
    }
    popover_shell::<H>(
        PopoverShell {
            key: "follow-through-check-backs-popover",
            anchor: FOLLOW_THROUGH_CHECK_BACK_CHIP_KEY,
            label: "Check-backs",
            heading: "Checking back",
            footer: "At each time Aiden posts the note here and answers it. Stopping a reply keeps these.",
        },
        list,
        p,
        t,
    )
}

/// `FollowChip`'s window `online` listener: back online after a drop, followed pull requests may
/// have moved meanwhile, so every follow reads again soon. Only while a pull request is followed
/// (the listener lives in the mounted follow chip).
pub fn follow_through_went_online<H: FollowThroughChipsHost + 'static>(host: &mut H, tx: &mut Tx) {
    let following =
        host.follow_through().is_some_and(|state| state.pull_requests.iter().any(|f| f.state == "following"));
    if following {
        host.nudge_all_followed_pull_requests(tx);
    }
}

/// `FollowThroughChipList`: the chips (each with its popover when open); `None` while nothing is
/// running, followed or due to check back.
pub fn follow_through_chips<H: FollowThroughChipsHost + 'static>(host: &H, p: &Pal, t: &Type) -> Option<El> {
    let state = host.follow_through()?;
    if !has_active_follow_through(Some(state)) {
        return None;
    }
    let ui = host.follow_through_chips_state();
    let running = state.jobs.iter().filter(|job| job.state == "running").count();
    let active: Vec<&PullRequestFollowView> = state.pull_requests.iter().filter(|f| f.state == "following").collect();
    let visible: Vec<&CheckBackView> = state.check_backs.iter().filter(|c| !ui.cancelling.contains(&c.id)).collect();
    let mut strip = row().key("composer-follow-through-chips").items_center().gap(2.0).min_w(0.0);

    if running > 0 {
        let noun = if running == 1 { "job" } else { "jobs" };
        let mut wrap = el().key("composer-follow-through-jobs").child(chip_trigger::<H>(
            ChipTrigger {
                key: FOLLOW_THROUGH_JOBS_CHIP_KEY,
                glyph: &lucide::SQUARE_TERMINAL,
                label: format!("{running} in background"),
                aria_label: format!("{running} background {noun} running"),
                tone: None,
                which: FollowThroughPopover::Jobs,
            },
            p,
            t,
        ));
        if ui.open == Some(FollowThroughPopover::Jobs) {
            wrap = wrap.child(jobs_popover(host, state, p, t));
        }
        strip = strip.child(wrap);
    }
    if let Some(first) = active.first() {
        let failing = active.iter().any(|f| {
            f.status.as_deref().is_some_and(|status| status.contains("failing") || status.contains("conflict"))
        });
        let (label, aria) = if active.len() == 1 {
            (format!("Following #{}", first.number), format!("Following pull request {}", first.number))
        } else {
            (format!("Following {} PRs", active.len()), format!("Following {} pull requests", active.len()))
        };
        let mut wrap = el().key("composer-follow-through-follows").child(chip_trigger::<H>(
            ChipTrigger {
                key: FOLLOW_THROUGH_FOLLOW_CHIP_KEY,
                glyph: &lucide::GIT_PULL_REQUEST,
                label,
                aria_label: aria,
                tone: failing.then_some(Tone::Red),
                which: FollowThroughPopover::Follows,
            },
            p,
            t,
        ));
        if ui.open == Some(FollowThroughPopover::Follows) {
            wrap = wrap.child(follows_popover::<H>(state, p, t));
        }
        strip = strip.child(wrap);
    }
    if let Some(first) = visible.first() {
        let now = host.follow_through_now();
        let label = check_back_chip_label(&visible, |fire_at| host.check_back_when(fire_at, now));
        let aria = if visible.len() == 1 {
            label.clone()
        } else {
            format!("{} check-backs pending, next {}", visible.len(), host.check_back_when(first.fire_at, now))
        };
        let mut wrap = el().key("composer-follow-through-check-backs").child(chip_trigger::<H>(
            ChipTrigger {
                key: FOLLOW_THROUGH_CHECK_BACK_CHIP_KEY,
                glyph: &lucide::ALARM_CLOCK,
                label,
                aria_label: aria,
                tone: None,
                which: FollowThroughPopover::CheckBacks,
            },
            p,
            t,
        ));
        if ui.open == Some(FollowThroughPopover::CheckBacks) {
            wrap = wrap.child(check_backs_popover(host, &visible, p, t));
        }
        strip = strip.child(wrap);
    }
    Some(strip)
}
