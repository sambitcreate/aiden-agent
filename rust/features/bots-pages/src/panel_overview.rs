//! The Bot panel's Activity overview (`renderer/main/bots/bot-panel-overview.tsx`,
//! `bot-panel-activity.tsx`): routines or a suggested first one, the computer and browser cards,
//! the workspace rows, and every step of the latest replies.
//!
//! Times are shown on the clock `to_local` gives, so the caller decides the time zone.

use std::collections::HashMap;

use aiden_bot_computers::shared::{BotComputerRunState, BotComputerStatus};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::activity_mark::{self, ActivityMark, MarkProps};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::marks::memory_card_icon;
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::components::text::empty_state;
use aiden_ui::live_guard::live_guard_you;
use aiden_ui::pal::Tone;
use aiden_ui::typo::weight;
use aiden_ui::{FocusExt, Pal, Type};
use rune::{El, TextStyle, col, el, icon, row, text};

use crate::activity_log::{BotActivityReply, format_bot_activity_when, format_bot_local_date_time};
use crate::activity_recap::bot_step_row;
use crate::computer_tab::bot_computer_overview_status;
use crate::routines::{BotScheduledRoutine, enable_switch};
use crate::wake_ups::{BotWakeUpRoutine, bot_wake_up_when};
use crate::{ActionCallback, SimpleCallback};

/// Replies shown before "Show more" (`INITIAL_REPLIES`).
pub const INITIAL_REPLIES: usize = 5;
/// The saved choice to hide the suggested first routine, per Bot (`SUGGESTED_HIDDEN_KEY_PREFIX`).
pub const SUGGESTED_HIDDEN_KEY_PREFIX: &str = "aiden-agent.bot-panel.suggested-hidden.";
/// The button that adds a routine: focus comes back to it from the editor.
pub const ADD_ROUTINE_KEY: &str = "bot-overview-add-routine";
/// The first row of the workspace card: always there, so focus has somewhere to go when the row
/// the person used leaves.
pub const MEMORY_ROW_KEY: &str = "bot-overview-memory";

/// What the person asks for on the overview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotOverviewAction {
    /// "All", and the "Routines & watches" row.
    OpenRoutines,
    AddRoutine,
    /// The suggested first routine: the editor opens filled in and nothing is saved yet.
    CreateSuggested,
    HideSuggested,
    RetryRoutines,
    EditRoutine(String),
    ToggleRoutine {
        id: String,
        enabled: bool,
    },
    CancelWakeUp(String),
    OpenComputer,
    OpenBrowser,
    OpenMemory,
    OpenOpenWork,
    OpenInstructions,
    RetryActivity,
    /// "Show N more" and "Show less".
    ShowAllActivity(bool),
}

/// The Bot's routines as the overview shows them.
#[derive(Debug, Clone, Copy)]
pub enum BotOverviewRoutines<'a> {
    Loading,
    Failed,
    Ready {
        routines: &'a [BotScheduledRoutine],
        wake_ups: &'a [BotWakeUpRoutine],
        /// The switches still being saved, and what each was set to.
        toggling: &'a HashMap<String, bool>,
    },
}

/// The Bot's conversation as the overview shows it.
#[derive(Debug, Clone, Copy)]
pub enum BotOverviewActivity<'a> {
    Loading,
    Failed,
    Ready(&'a [BotActivityReply]),
}

/// `BotPanelOverview` props.
pub struct BotOverviewProps<'a> {
    pub bot_id: &'a str,
    pub bot_name: &'a str,
    pub routines: BotOverviewRoutines<'a>,
    pub suggested_hidden: bool,
    /// The Bot's computer, where this machine has Bot computers.
    pub computer: Option<&'a BotComputerStatus>,
    /// The Bot's own small avatar, for the computer card.
    pub avatar: El,
    pub browser_shown: bool,
    /// "2 things", "Nothing yet"; none while it is read.
    pub memory: Option<String>,
    /// "3", "None"; none while it is read.
    pub open_work: Option<String>,
    pub instructions: &'a str,
    pub activity: BotOverviewActivity<'a>,
    pub show_all_activity: bool,
    pub now: i64,
    pub to_local: &'a dyn Fn(i64) -> i64,
    pub reduced_motion: bool,
    /// Seconds, for the starting mark.
    pub clock: f64,
}

/// `openWorkValue`: how many items wait or are open.
pub fn bot_open_work_value(open: usize) -> String {
    if open == 0 { "None".to_owned() } else { open.to_string() }
}

/// `memoryValue`: what the Memory row says about `count` saved things.
pub fn bot_memory_value(readable: bool, count: usize) -> String {
    match (readable, count) {
        (false, _) => "Couldn’t be read".to_owned(),
        (true, 0) => "Nothing yet".to_owned(),
        (true, 1) => "1 thing".to_owned(),
        (true, n) => format!("{n} things"),
    }
}

/// `firstInstructionLine`.
pub fn first_instruction_line(instructions: &str) -> &str {
    instructions.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default()
}

fn medium(style: TextStyle) -> TextStyle {
    TextStyle { weight: weight::MEDIUM, ..style }
}

/// `SectionHeader` over its card.
fn section(key: &str, title: &str, actions: Vec<El>, body: El, p: &Pal, t: &Type) -> El {
    let header = row()
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(4.0)
        .mb(8.0)
        .child(
            text(title.to_owned())
                .role("heading")
                .level(2)
                .font(medium(t.small))
                .color(p.text2)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
        .children((!actions.is_empty()).then(|| row().items_center().gap(4.0).children(actions)));
    col().key(key.to_owned()).role("region").label(title.to_owned()).w_full().min_w(0.0).child(header).child(body)
}

fn card(p: &Pal) -> El {
    col().w_full().min_w(0.0).radius(RADII.card).clip_rounded(RADII.card).fill(p.well)
}

fn between_rows(p: &Pal) -> El {
    row().w_full().px(14.0).a11y_hidden().child(el().h(1.0).grow(1.0).fill(p.separator))
}

/// `ROW_BUTTON_CLASS`.
fn row_button<S: 'static>(
    key: String,
    label: &str,
    description: Option<&str>,
    py: f32,
    on_press: impl Fn(&mut S) + 'static,
    p: &Pal,
) -> El {
    let mut button = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(12.0)
        .px(14.0)
        .py(py)
        .hover_fill(p.list_hover)
        .focus_fill(p.list_hover)
        .focus_inset(p)
        .on_press(move |s: &mut S| on_press(s))
        .press_on_return();
    if let Some(description) = description {
        button = button.description(description.to_owned());
    }
    button
}

fn lead(source: &'static aiden_icons::Icon, p: &Pal) -> El {
    icon(source, 16.0).color(p.text2).a11y_hidden()
}

fn chevron(p: &Pal) -> El {
    icon(&lucide::CHEVRON_RIGHT, 16.0).color(p.text3).a11y_hidden()
}

fn title_text(title: &str, style: TextStyle, p: &Pal) -> El {
    text(title.to_owned()).font(style).color(p.text).truncate().min_w(0.0)
}

fn sub_text(line: String, p: &Pal, t: &Type) -> El {
    text(line).font(t.small).color(p.text2).truncate().min_w(0.0).mt(2.0)
}

fn bar(w: f32, h: f32, p: &Pal) -> El {
    pulsing(el().w(w).max_w(w).h(h).radius(RADII.pill).fill(p.control))
}

fn retry_button<S: 'static>(key: &str, on_press: impl Fn(&mut S) + 'static, p: &Pal, t: &Type) -> El {
    Button::new(key.to_owned(), "Try again")
        .size(Size::Small)
        .variant(Variant::Filled)
        .icon(&lucide::ROTATE_CCW)
        // The button leaves with the message, so focus goes to a row that stays.
        .on_press(move |s: &mut S, tx| {
            on_press(s);
            tx.return_focus(MEMORY_ROW_KEY, false);
        })
        .build(p, t)
}

fn routines_section<S: 'static>(
    props: &BotOverviewProps<'_>,
    on_action: &ActionCallback<S, BotOverviewAction>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let (routines, wake_ups, toggling) = match props.routines {
        BotOverviewRoutines::Loading => {
            let body = card(p)
                .role("status")
                .label("Loading routines")
                .px(14.0)
                .py(14.0)
                .gap(8.0)
                .child(bar(128.0, 12.0, p))
                .child(bar(176.0, 10.0, p));
            return Some(section("bot-overview-routines", "Routines", Vec::new(), body, p, t));
        }
        BotOverviewRoutines::Failed => {
            let retry = on_action.clone();
            let body = card(p).role("alert").child(
                row()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .px(14.0)
                    .py(12.0)
                    .child(
                        text("Couldn’t load routines.").font(t.small).color(p.text2).wrap().grow(1.0).w(0.0).min_w(0.0),
                    )
                    .child(retry_button(
                        "bot-overview-routines-retry",
                        move |s: &mut S| retry(s, BotOverviewAction::RetryRoutines),
                        p,
                        t,
                    )),
            );
            return Some(section("bot-overview-routines", "Routines", Vec::new(), body, p, t));
        }
        BotOverviewRoutines::Ready { routines, wake_ups, toggling } => (routines, wake_ups, toggling),
    };
    if routines.is_empty() && wake_ups.is_empty() {
        if props.suggested_hidden {
            return None;
        }
        let (hide, create) = (on_action.clone(), on_action.clone());
        let hide = Button::new("bot-overview-hide-suggested", "Hide")
            .size(Size::Small)
            .variant(Variant::Transparent)
            .tint(p.text2)
            .hover_tint(p.text)
            .on_press(move |s: &mut S, tx| {
                hide(s, BotOverviewAction::HideSuggested);
                tx.return_focus(MEMORY_ROW_KEY, false);
            })
            .build(p, t);
        let body = card(p).child(
            row_button(
                "bot-overview-create-routine".to_owned(),
                "Create a routine",
                None,
                12.0,
                move |s: &mut S| create(s, BotOverviewAction::CreateSuggested),
                p,
            )
            .child(lead(&lucide::CLOCK, p))
            .child(title_text("Create a routine", t.regular, p).grow(1.0))
            .child(chevron(p)),
        );
        return Some(section("bot-overview-suggested", "Suggested", vec![hide], body, p, t));
    }
    let (all, add) = (on_action.clone(), on_action.clone());
    let actions = vec![
        Button::new("bot-overview-all-routines", "All")
            .size(Size::Small)
            .variant(Variant::Transparent)
            .tint(p.text2)
            .on_press(move |s: &mut S, _| all(s, BotOverviewAction::OpenRoutines))
            .build(p, t),
        Button::new(ADD_ROUTINE_KEY, "")
            .aria_label("Add routine")
            .size(Size::Small)
            .variant(Variant::Transparent)
            .icon(&lucide::PLUS)
            .icon_size(14.0)
            .icon_only()
            .on_press(move |s: &mut S, _| add(s, BotOverviewAction::AddRoutine))
            .build(p, t)
            .help("Add routine"),
    ];
    // Without its last row the section makes way for the suggestion, and Add routine leaves too.
    let after_cancel = if routines.len() + wake_ups.len() > 1 { ADD_ROUTINE_KEY } else { MEMORY_ROW_KEY };
    // One list, oldest first, whoever set each (`scheduled-bot-routines.ts:1187`).
    let mut rows: Vec<(usize, El)> = routines
        .iter()
        .map(|routine| (routine.order, routine_row(routine, toggling, props, on_action, p, t)))
        .chain(
            wake_ups.iter().map(|wake_up| (wake_up.order, wake_up_row(wake_up, after_cancel, props, on_action, p, t))),
        )
        .collect();
    rows.sort_by_key(|(order, _)| *order);
    let mut list = card(p).key("bot-overview-routine-list").role("list").label("Routines");
    for (index, (_, item)) in rows.into_iter().enumerate() {
        if index > 0 {
            list = list.child(between_rows(p));
        }
        list = list.child(item);
    }
    Some(section("bot-overview-routines", "Routines", actions, list, p, t))
}

/// `BotRoutineRowSummary` with its switch.
fn routine_row<S: 'static>(
    routine: &BotScheduledRoutine,
    toggling: &HashMap<String, bool>,
    props: &BotOverviewProps<'_>,
    on_action: &ActionCallback<S, BotOverviewAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let note = if routine.pending_fire_count > 0 {
        Some("Finishing an earlier run".to_owned())
    } else {
        routine.overdue_since.map(|at| format!("Overdue since {}", format_bot_local_date_time((props.to_local)(at))))
    };
    let described = match &note {
        Some(note) => format!("{}. {note}", routine.label),
        None => routine.label.clone(),
    };
    let copy = col()
        .grow(1.0)
        .w(0.0)
        .min_w(0.0)
        .child(title_text(&routine.name, medium(t.regular), p))
        .child(sub_text(routine.label.clone(), p, t))
        .children(
            note.map(|note| text(note).font(t.small).color(p.status(Tone::Warning).ink).wrap().min_w(0.0).mt(2.0)),
        );
    let (edit, toggle) = (on_action.clone(), on_action.clone());
    let edit_id = routine.id.clone();
    let mut open = row_button(
        format!("bot-overview-routine-open-{}", routine.id),
        &routine.name,
        Some(&described),
        12.0,
        move |s: &mut S| edit(s, BotOverviewAction::EditRoutine(edit_id.clone())),
        p,
    )
    .w(0.0)
    .grow(1.0)
    .child(lead(&lucide::CLOCK, p))
    .child(copy);
    if toggling.contains_key(&routine.id) {
        // `disabled:opacity-70`.
        open = open.disabled(true).opacity(0.7);
    }
    let toggle =
        std::rc::Rc::new(move |s: &mut S, (id, enabled)| toggle(s, BotOverviewAction::ToggleRoutine { id, enabled }));
    row()
        .key(format!("bot-overview-routine-{}", routine.id))
        .role("listitem")
        .w_full()
        .min_w(0.0)
        .items_center()
        .child(open)
        .child(el().pl(8.0).pr(14.0).child(enable_switch("bot-overview-routine-switch", routine, toggling, toggle, p)))
}

/// `BotWakeUpRow`: the note, when it fires, and Cancel. The row leaves at once, so the keyboard goes
/// to `then`.
fn wake_up_row<S: 'static>(
    wake_up: &BotWakeUpRoutine,
    then: &'static str,
    props: &BotOverviewProps<'_>,
    on_action: &ActionCallback<S, BotOverviewAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let when = wake_up.next_run_at.map(|at| bot_wake_up_when(at, props.now));
    let title = row()
        .min_w(0.0)
        .gap(4.0)
        .child(title_text(&wake_up.name, medium(t.regular), p))
        .children(when.map(|when| text(when).font(t.regular).color(p.text2).nowrap()));
    let cancel = wake_up.can_cancel().then(|| {
        let (cancel, id) = (on_action.clone(), wake_up.id.clone());
        Button::new(format!("bot-overview-wake-up-cancel-{}", wake_up.id), "Cancel")
            .aria_label(format!("Cancel {}", wake_up.name))
            .size(Size::Small)
            .variant(Variant::Filled)
            .on_press(move |s: &mut S, tx| {
                cancel(s, BotOverviewAction::CancelWakeUp(id.clone()));
                tx.return_focus(then, false);
            })
            .build(p, t)
    });
    row()
        .key(format!("bot-overview-wake-up-{}", wake_up.id))
        .role("listitem")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(12.0)
        .px(14.0)
        .py(12.0)
        .child(lead(&lucide::ALARM_CLOCK, p))
        .child(col().grow(1.0).w(0.0).min_w(0.0).child(title).child(sub_text(wake_up.prompt.clone(), p, t)))
        .children(cancel)
}

/// A 72 × 44 picture beside a card's words.
fn thumbnail(p: &Pal) -> El {
    el().size(72.0, 44.0)
        .radius(RADII.control)
        .clip_rounded(RADII.control)
        .fill(p.control)
        .items_center()
        .justify_center()
        .a11y_hidden()
}

/// `ComputerPreviewTile`.
fn computer_tile(state: BotComputerRunState, avatar: El, reduced: bool, clock: f64, p: &Pal, t: &Type) -> El {
    let tile = thumbnail(p).key("bot-computer-thumbnail");
    match state {
        BotComputerRunState::Starting | BotComputerRunState::WaitingForSlot => {
            let mark = MarkProps { size: 16.0, ..MarkProps::new(ActivityMark::Bounce) };
            tile.child(activity_mark::view(mark, p.text2, reduced, clock))
        }
        BotComputerRunState::Stopped | BotComputerRunState::Stopping => {
            let z = TextStyle { size: 9.0, weight: weight::SEMIBOLD, line_height: 9.0, ..t.mini };
            tile.child(el().opacity(0.55).grayscale(1.0).child(avatar)).child(
                row()
                    .pin(Some(4.0), Some(8.0), None, None)
                    .items_end()
                    .gap(2.0)
                    .child(text("z").font(TextStyle { size: 7.0, line_height: 7.0, ..z }).color(p.text3))
                    .child(text("z").font(z).color(p.text3)),
            )
        }
        BotComputerRunState::Running => tile.child(avatar).child(
            el().pin(Some(6.0), Some(6.0), None, None).size(8.0, 8.0).radius(RADII.pill).fill(p.support[1].fill),
        ),
        BotComputerRunState::Stale => tile.child(avatar),
    }
}

fn card_words(title: &str, status: &str, p: &Pal, t: &Type) -> El {
    col().grow(1.0).w(0.0).min_w(0.0).child(title_text(title, medium(t.regular), p)).child(sub_text(
        status.to_owned(),
        p,
        t,
    ))
}

/// The Computer card (`ComputerOverviewSection`). Pressing it opens the Computer view; the caller
/// decides whether that starts it.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn bot_computer_overview_section<S: 'static>(
    bot_name: &str,
    computer: &BotComputerStatus,
    avatar: El,
    on_open: SimpleCallback<S>,
    (reduced, clock): (bool, f64),
    p: &Pal,
    t: &Type,
) -> El {
    let status = bot_computer_overview_status(computer);
    // A shared computer is named for itself, not for this Bot.
    let title = if computer.shared { computer.computer_name.clone() } else { format!("{bot_name}’s computer") };
    let button =
        row_button("bot-computer-card".to_owned(), &title, Some(&status), 10.0, move |s: &mut S| on_open(s), p)
            .child(card_words(&title, &status, p, t))
            .child(computer_tile(computer.state, avatar, reduced, clock, p, t));
    section("bot-overview-computer", "Computer", Vec::new(), card(p).child(live_guard_you(button)), p, t)
}

/// The Browser card (`BrowserOverviewSection`).
pub fn bot_browser_overview_section<S: 'static>(
    bot_id: &str,
    bot_name: &str,
    on_open: SimpleCallback<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let title = format!("{bot_name}’s browser");
    let status = "Open browser view";
    let button =
        row_button(format!("bot-browser-card-{bot_id}"), &title, Some(status), 10.0, move |s: &mut S| on_open(s), p)
            .child(card_words(&title, status, p, t))
            .child(thumbnail(p).child(icon(&lucide::GLOBE, 20.0).color(p.text2)));
    section("bot-overview-browser", "Browser", Vec::new(), card(p).child(button), p, t)
}

fn workspace_section<S: 'static>(
    props: &BotOverviewProps<'_>,
    on_action: &ActionCallback<S, BotOverviewAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let valued = |key: &str, glyph: El, title: &str, value: Option<&str>, action: BotOverviewAction| {
        let cb = on_action.clone();
        row_button(key.to_owned(), title, value, 12.0, move |s: &mut S| cb(s, action.clone()), p)
            .child(glyph)
            .child(title_text(title, t.regular, p).grow(1.0))
            .children(value.map(|value| text(value.to_owned()).font(t.small).color(p.text2).nowrap()))
            .child(chevron(p))
    };
    let preview = Some(first_instruction_line(props.instructions)).filter(|line| !line.is_empty());
    let instructions = {
        let cb = on_action.clone();
        row_button(
            "bot-overview-instructions".to_owned(),
            "Instructions",
            preview,
            12.0,
            move |s: &mut S| cb(s, BotOverviewAction::OpenInstructions),
            p,
        )
        .child(lead(&lucide::FILE_TEXT, p))
        .child(
            col()
                .grow(1.0)
                .w(0.0)
                .min_w(0.0)
                .child(title_text("Instructions", t.regular, p))
                .children(preview.map(|line| sub_text(line.to_owned(), p, t))),
        )
        .child(chevron(p))
    };
    let body = card(p)
        .child(valued(
            MEMORY_ROW_KEY,
            memory_card_icon(16.0, p).color(p.text2).a11y_hidden(),
            "Memory",
            props.memory.as_deref(),
            BotOverviewAction::OpenMemory,
        ))
        .child(between_rows(p))
        .child(valued(
            "bot-overview-open-work",
            lead(&lucide::LIST_TODO, p),
            "Open work",
            props.open_work.as_deref(),
            BotOverviewAction::OpenOpenWork,
        ))
        .child(between_rows(p))
        .child(valued(
            "bot-overview-routines-row",
            lead(&lucide::CLOCK, p),
            "Routines & watches",
            None,
            BotOverviewAction::OpenRoutines,
        ))
        .child(between_rows(p))
        .child(instructions);
    section("bot-overview-workspace", "Workspace", Vec::new(), body, p, t)
}

/// `ActivityReply`.
fn reply_card(reply: &BotActivityReply, props: &BotOverviewProps<'_>, p: &Pal, t: &Type) -> El {
    let title = if reply.routine { format!("{} (routine)", reply.title) } else { reply.title.clone() };
    let when = format_bot_activity_when(reply.at.map(props.to_local), (props.to_local)(props.now));
    let label = format!("{when} · {title}");
    let mut steps = col().role("list").label(format!("Steps for {title}")).w_full().min_w(0.0);
    for step in &reply.steps {
        steps = steps.child(bot_step_row(step, !props.reduced_motion, p, t));
    }
    card(p)
        .key(format!("bot-activity-reply-{}", reply.id))
        .role("region")
        .label(label.clone())
        .px(14.0)
        .py(10.0)
        .child(text(label).role("heading").level(3).font(medium(t.small)).color(p.text2).truncate().min_w(0.0).mb(6.0))
        .child(steps)
}

fn activity_section<S: 'static>(
    props: &BotOverviewProps<'_>,
    on_action: &ActionCallback<S, BotOverviewAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let body = match props.activity {
        BotOverviewActivity::Failed => {
            let red = p.status(Tone::Red);
            let retry = on_action.clone();
            row()
                .key("bot-activity-failed")
                .role("alert")
                .items_center()
                .justify_between()
                .gap(12.0)
                .padding(12.0)
                .radius(RADII.card)
                .fill(red.surface)
                .child(
                    text(format!("Aiden couldn’t load {}’s activity.", props.bot_name))
                        .font(t.small)
                        .color(red.ink)
                        .wrap()
                        .grow(1.0)
                        .w(0.0)
                        .min_w(0.0),
                )
                .child(retry_button(
                    "bot-activity-retry",
                    move |s: &mut S| retry(s, BotOverviewAction::RetryActivity),
                    p,
                    t,
                ))
        }
        BotOverviewActivity::Loading => {
            let line = || pulsing(el().w_full().h(12.0).radius(RADII.pill).fill(p.control));
            card(p)
                .key("bot-activity-loading")
                .role("status")
                .label("Loading activity")
                .px(14.0)
                .py(12.0)
                .gap(8.0)
                .child(line())
                .child(line())
                .child(line())
        }
        BotOverviewActivity::Ready([]) => {
            let empty =
                format!("When {} reads, searches or edits something, every step shows up here.", props.bot_name);
            card(p).key("bot-activity-empty").padding(16.0).child(empty_state(
                "No activity yet",
                Some(empty),
                None,
                true,
                p,
                t,
            ))
        }
        BotOverviewActivity::Ready(replies) => {
            let shown = if props.show_all_activity { replies.len() } else { replies.len().min(INITIAL_REPLIES) };
            let hidden = replies.len() - shown;
            let mut list = col().key("bot-activity-log").w_full().min_w(0.0).gap(10.0);
            for reply in &replies[..shown] {
                list = list.child(reply_card(reply, props, p, t));
            }
            if replies.len() > INITIAL_REPLIES {
                let toggle = on_action.clone();
                let label = if hidden > 0 { format!("Show {hidden} more") } else { "Show less".to_owned() };
                list = list.child(
                    row().w_full().justify_center().child(
                        Button::new("bot-activity-show-more", label)
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .tint(p.text2)
                            .on_press(move |s: &mut S, _| toggle(s, BotOverviewAction::ShowAllActivity(hidden > 0)))
                            .build(p, t),
                    ),
                );
            }
            list
        }
    };
    section("bot-overview-activity", "Recent activity", Vec::new(), body, p, t)
}

/// `BotPanelOverview`.
pub fn bot_panel_overview<S: 'static>(
    props: BotOverviewProps<'_>,
    on_action: ActionCallback<S, BotOverviewAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut body = col().key("bot-panel-overview").w_full().min_w(0.0).gap(20.0);
    if let Some(routines) = routines_section(&props, &on_action, p, t) {
        // Only the person adds, changes or hides a routine.
        body = body.child(live_guard_you(routines));
    }
    if let Some(computer) = props.computer {
        let open = on_action.clone();
        body = body.child(bot_computer_overview_section(
            props.bot_name,
            computer,
            props.avatar.clone(),
            std::rc::Rc::new(move |s: &mut S| open(s, BotOverviewAction::OpenComputer)),
            (props.reduced_motion, props.clock),
            p,
            t,
        ));
    }
    if props.browser_shown {
        let open = on_action.clone();
        body = body.child(bot_browser_overview_section(
            props.bot_id,
            props.bot_name,
            std::rc::Rc::new(move |s: &mut S| open(s, BotOverviewAction::OpenBrowser)),
            p,
            t,
        ));
    }
    body.child(workspace_section(&props, &on_action, p, t)).child(activity_section(&props, &on_action, p, t))
}
