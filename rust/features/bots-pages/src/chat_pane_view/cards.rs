//! What a Bot tells or offers inside the conversation: connections, suggestions, receipts and the
//! notices at its end (`BotNoticeCard`, `SuggestionCard` and `ReceiptLine`).

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::notice_card::NoticeTone;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{Color, El, Icon, ScrollSpec, col, el, icon, row};
use serde_json::Value;

use super::{Cb, button, press, text};
use crate::chat_pane::{
    BOT_ACCESS_CHANGED_TEXT, BOT_INTERRUPTED_TEXT, BotCard, BotChatPaneAction, BotChatPaneState, BotUsageLimitWait,
    json_str, proposal_when,
};
use crate::chat_pause::BotSessionState;
use crate::look::asks::{lines, note_card};
use crate::look::{quiet_note, receipt, receipt_button};
use crate::routine_change_card::{routine_change_card, suggestion_words};
use crate::shared_computers::{held_change_lines, held_title, widens_reason};
use crate::transcript_rows::BotTranscriptRow;
use crate::turns::BotSkippedRoutineEntry;

/// The mark of something that was added or started.
fn done_mark(p: &Pal) -> Option<(&'static Icon, Color)> {
    Some((&lucide::CHECK, p.status(Tone::Green).ink))
}

/// A quiet mark in the line's own ink.
fn mark(glyph: &'static Icon, p: &Pal) -> Option<(&'static Icon, Color)> {
    Some((glyph, p.text3))
}

pub(crate) fn plugin_name(id: &str) -> String {
    match id {
        "gmail" => "Gmail".to_owned(),
        "notion" => "Notion".to_owned(),
        "slack" => "Slack".to_owned(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                None => "App".to_owned(),
            }
        }
    }
}

/// A connected or refused app: its tile, its name and what became of it, in one short row.
pub(crate) fn connect_settled(key: String, name: String, connected: bool, p: &Pal, t: &Type) -> El {
    let state = if connected {
        badge("Connected", BadgeColor::Green, false, p, t)
    } else {
        text("Not connected".to_owned(), t.small, p.text2).nowrap()
    };
    let row = row()
        .key(key)
        .role("group")
        .label(name.clone())
        .w(CARD_WIDTH)
        .max_w_full()
        .min_w(0.0)
        .items_center()
        .gap(12.0)
        .px(12.0)
        .py(10.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(app_tile(24.0, p))
        .child(text(name, t.regular, p.text).grow(1.0).min_w(0.0).truncate())
        .child(state);
    card_place(aiden_ui::live_guard::live_guard_you(row))
}

/// The app's place on a Connect card.
fn app_tile(side: f32, p: &Pal) -> El {
    el().size(side, side)
        .radius(RADII.control)
        .fill(p.control)
        .items_center()
        .justify_center()
        .a11y_hidden()
        .child(icon(&lucide::PLUG, side / 2.0).color(p.text2))
}

/// A connection the Bot asks for.
pub(crate) fn connect_ask(key: String, name: &str, reason: String, actions: Vec<El>, p: &Pal, t: &Type) -> El {
    let mut card =
        aiden_ui::components::notice_card::NoticeCard::new(key, format!("Connect {name}"), name).actions(actions);
    card.icon_tile = Some(app_tile(32.0, p));
    card.body = Some(lines([(reason, p.text2)], t));
    card_place(aiden_ui::components::notice_card::notice_card(card, p, t).w(CARD_WIDTH).max_w_full())
}

/// `max-w-md`: how wide a Connect card gets.
const CARD_WIDTH: f32 = 448.0;

/// The line of the conversation a narrow card stands at the start of.
fn card_place(card: El) -> El {
    rune::row().w_full().min_w(0.0).child(card)
}

pub(super) fn connect_card<S: 'static>(row_id: &str, card: &Value, busy: bool, cb: &Cb<S>, p: &Pal, t: &Type) -> El {
    let plugin_id = json_str(card, "pluginId").unwrap_or_default();
    let status = json_str(card, "status").unwrap_or_else(|| "pending".to_owned());
    let name = plugin_name(&plugin_id);
    let key = format!("bcp-connect-{row_id}");
    if matches!(status.as_str(), "connected" | "dismissed") {
        return connect_settled(key, name, status == "connected", p, t);
    }
    let not_now = Button::<S>::new(format!("bcp-connect-not-now-{row_id}"), "Not now")
        .aria_label(format!("Not now for {name}"))
        .variant(Variant::Transparent)
        .size(Size::Small)
        .disabled(busy)
        .on_press(press(cb, BotChatPaneAction::DismissConnection { plugin_id: plugin_id.clone() }))
        .build(p, t);
    // An app that is connected already only has to be added to this Bot.
    let action = if status == "needs_access" {
        BotChatPaneAction::AddConnection { plugin_id }
    } else {
        BotChatPaneAction::Connect { plugin_id }
    };
    let connect = Button::<S>::new(format!("bcp-connect-btn-{row_id}"), "Connect")
        .aria_label(format!("Connect {name}"))
        .variant(Variant::Accent)
        .size(Size::Small)
        .disabled(busy)
        .on_press(press(cb, action))
        .build(p, t);
    connect_ask(key, &name, json_str(card, "reason").unwrap_or_default(), vec![not_now, connect], p, t)
}

/// The icon that says what starts a suggested routine.
fn routine_icon(proposal: &Value) -> &'static Icon {
    match proposal.get("trigger").and_then(|trigger| json_str(trigger, "type")).as_deref() {
        Some("webhook") => &lucide::LINK_2,
        Some("file_change") => &lucide::FOLDER_OPEN,
        Some("watch") => &lucide::EYE,
        _ => &lucide::CALENDAR_CLOCK,
    }
}

/// A suggestion that waits folded while a newer one shows: "Waiting: … · Show".
pub(super) fn folded<S: 'static>(entry_id: &str, label: &str, cb: &Cb<S>, p: &Pal, t: &Type) -> El {
    let show = Button::<S>::new(format!("bcp-show-{entry_id}"), "Show")
        .on_press(press(cb, BotChatPaneAction::ShowSuggestion { id: entry_id.to_owned() }));
    let show = receipt_button(show, "Show", p, t).label(format!("Show {label}"));
    let line = format!("Waiting: {label}");
    receipt(format!("bcp-folded-{entry_id}"), mark(&lucide::LIGHTBULB, p), &line, Some(show), p, t)
}

/// "Why not?" and its four answers, under the refused suggestion.
fn why_not<S: 'static>(state: &BotChatPaneState, proposal_id: &str, name: &str, cb: &Cb<S>, p: &Pal, t: &Type) -> El {
    let mut group = row()
        .key(format!("bcp-why-not-{proposal_id}"))
        .role("group")
        .label(format!("Why not {name}?"))
        .w_full()
        .flex_wrap()
        .justify_center()
        .gap(6.0)
        .py(4.0);
    for (code, label) in [
        ("not_useful", "Not useful"),
        ("wrong_time", "Wrong time"),
        ("already_have", "Already have this"),
        ("other", "Something else"),
    ] {
        let action = BotChatPaneAction::WhyNotReason { proposal_id: proposal_id.to_owned(), reason: code.to_owned() };
        let key = format!("bcp-why-not-{proposal_id}-{code}");
        let busy = state.proposal_busy.is_some();
        group = group.child(button(key, label, Variant::Filled, Size::Small, busy, cb.clone(), action, p, t));
    }
    group
}

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
pub(super) fn routine_proposal_view<S: 'static>(
    state: &BotChatPaneState,
    row_id: &str,
    proposal: &Value,
    status: &str,
    superseded_by: Option<&str>,
    shown_suggestion: Option<&str>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let proposal_id = json_str(proposal, "proposalId").unwrap_or_default();
    let name = json_str(proposal, "name").unwrap_or_default();
    let when = proposal_when(proposal);
    let words = suggestion_words(proposal, &name);
    let status = state.proposal_receipts.get(&proposal_id).map_or(status, |(status, _)| status.as_str());
    let key = format!("bcp-proposal-receipt-{row_id}");
    let glyph = routine_icon(proposal);
    if status == "dismissed" && superseded_by.is_some() {
        return receipt(key, mark(glyph, p), &format!("{name} · replaced by a newer suggestion"), None, p, t);
    }
    if status == "accepted" {
        return receipt(key, done_mark(p), &format!("{} {name} · {when}", words.accepted), None, p, t);
    }
    if status == "dismissed" {
        let why = state.proposal_why_not.get(&proposal_id).map(String::as_str);
        if why == Some("asking") {
            return why_not(state, &proposal_id, &name, cb, p, t);
        }
        let noted = if why == Some("given") { ". Noted, thanks." } else { "" };
        let ask = (why == Some("offered") && words.asks_why).then(|| {
            let ask = Button::<S>::new(format!("bcp-why-not-btn-{proposal_id}"), "Why not?")
                .on_press(press(cb, BotChatPaneAction::WhyNot { proposal_id: proposal_id.clone() }));
            receipt_button(ask, "Why not?", p, t).label(format!("Why not {name}?"))
        });
        return receipt(key, mark(glyph, p), &format!("{}: {name}{noted}", words.declined), ask, p, t);
    }
    if shown_suggestion != Some(row_id) {
        return folded(row_id, &words.label, cb, p, t);
    }
    let busy = state.proposal_busy.as_deref() == Some(proposal_id.as_str());
    if proposal.get("change").is_some() {
        return routine_change_card(row_id, proposal, busy, cb, p, t).w_full();
    }
    let answer = |key: String, label: &str, variant: Variant, decision: &str| {
        let action = BotChatPaneAction::RespondProposal {
            proposal_id: proposal_id.clone(),
            decision: decision.to_owned(),
            reason: None,
        };
        button(key, label, variant, Size::Small, busy, cb.clone(), action, p, t)
    };
    let not_now = answer(format!("bcp-proposal-not-now-{row_id}"), "Not now", Variant::Transparent, "dismiss");
    let adding = if busy { "Adding…" } else { "Add" };
    let add = answer(format!("bcp-proposal-add-{row_id}"), adding, Variant::Accent, "accept");
    let prompt = json_str(proposal, "prompt").unwrap_or_default();
    let body = lines([(format!("{name} · {when}"), p.text), (prompt, p.text2)], t);
    let key = format!("bcp-proposal-{row_id}");
    let icon = (glyph, NoticeTone::Neutral);
    note_card(key, words.label, icon, "Add a routine?", Some(body), vec![not_now, add], p, t)
}

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
pub(super) fn skill_proposal_view<S: 'static>(
    state: &BotChatPaneState,
    row_id: &str,
    proposal: &Value,
    status: &str,
    shown_suggestion: Option<&str>,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let proposal_id = json_str(proposal, "proposalId").unwrap_or_default();
    let name = json_str(proposal, "name").unwrap_or_default();
    let label = format!("Skill: {name}");
    let card = BotCard::Skill { proposal_id };
    let key = format!("bcp-skill-receipt-{row_id}");
    match if status == "pending" { state.card_receipt(&card).unwrap_or(status) } else { status } {
        "added" => return receipt(key, done_mark(p), &format!("Added skill: {name}"), None, p, t),
        "dismissed" => return receipt(key, mark(&lucide::SPARKLES, p), &format!("Not added: {name}"), None, p, t),
        _ => {}
    }
    if shown_suggestion != Some(row_id) {
        return folded(row_id, &label, cb, p, t);
    }
    let sending = state.card_busy(&card);
    let busy = sending.is_some();
    let title = if json_str(proposal, "origin").as_deref() == Some("folder") {
        "Use this skill?"
    } else if proposal.get("update").and_then(Value::as_bool) == Some(true) {
        "Update a skill?"
    } else {
        "Add a skill?"
    };
    let adding = if sending == Some("add") { "Adding…" } else { "Add" };
    let not_now = (format!("bcp-skill-not-now-{row_id}"), "Not now", Variant::Transparent, "dismiss");
    let add = (format!("bcp-skill-add-{row_id}"), adding, Variant::Accent, "add");
    let actions = [not_now, add]
        .map(|(key, label, variant, decision)| card_button(key, label, variant, busy, &card, decision, cb, p, t));
    let described = format!("{name} · {}", json_str(proposal, "description").unwrap_or_default());
    let body = lines([(described, p.text), (json_str(proposal, "preview").unwrap_or_default(), p.text2)], t);
    let icon = (&lucide::SPARKLES, NoticeTone::Neutral);
    note_card(format!("bcp-skill-{row_id}"), label, icon, title, Some(body), actions.into(), p, t)
}

pub(super) fn shown_suggestion_id(state: &BotChatPaneState, rows: &[BotTranscriptRow]) -> Option<String> {
    let waiting: Vec<&str> = rows
        .iter()
        .filter_map(|row| match row {
            BotTranscriptRow::RoutineProposal { id, status, superseded_by: None, .. } if status == "pending" => {
                Some(id.as_str())
            }
            BotTranscriptRow::SkillProposal { id, status, .. } if status == "pending" => Some(id.as_str()),
            BotTranscriptRow::LessonProposal { id, status, .. } if status == "pending" => Some(id.as_str()),
            _ => None,
        })
        .collect();
    if let Some(chosen) = &state.chosen_suggestion
        && waiting.contains(&chosen.as_str())
    {
        return Some(chosen.clone());
    }
    waiting.last().map(|s| (*s).to_owned())
}

/// `BotUsageLimitCard`.
pub(super) fn usage_limit_card<S: 'static>(
    state: &BotChatPaneState,
    wait: &BotUsageLimitWait,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let name = &state.bot_name;
    let provider = Some(wait.provider_label.trim()).filter(|label| !label.is_empty()).unwrap_or("the provider");
    let icon = (&lucide::HOURGLASS, NoticeTone::Neutral);
    let label = format!("{name} is waiting for a usage limit");
    if wait.trying || wait.next_try_at <= state.now_ms {
        return note_card("bcp-usage-limit", label, icon, format!("Trying {provider} again…"), None, Vec::new(), p, t);
    }
    let line = format!("Next try {}. {name} keeps the same model and carries on when the limit clears.", wait.next_try);
    let retry = button(
        "bcp-usage-limit-retry",
        "Retry now",
        Variant::Transparent,
        Size::Small,
        false,
        cb.clone(),
        BotChatPaneAction::RetryUsageLimit,
        p,
        t,
    );
    let title = format!("Waiting for {provider}’s usage limit");
    note_card("bcp-usage-limit", label, icon, title, Some(lines([(line, p.text2)], t)), vec![retry], p, t)
}

#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
fn card_button<S: 'static>(
    key: String,
    label: &str,
    variant: Variant,
    disabled: bool,
    card: &BotCard,
    decision: &str,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let action = BotChatPaneAction::AnswerCard { card: card.clone(), decision: decision.to_owned() };
    button(key, label, variant, Size::Small, disabled, cb.clone(), action, p, t)
}

/// The answer at the end of a receipt.
#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
fn receipt_answer<S: 'static>(
    key: String,
    label: &str,
    disabled: bool,
    card: &BotCard,
    decision: &str,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let action = BotChatPaneAction::AnswerCard { card: card.clone(), decision: decision.to_owned() };
    receipt_button(Button::<S>::new(key, label).disabled(disabled).on_press(press(cb, action)), label, p, t)
}

/// `LearnedLine`: "Learned: … · Undo" or "Tidied memory · Undo".
#[allow(clippy::too_many_arguments, reason = "view helper mirroring the React component props")]
pub(super) fn undo_line<S: 'static>(
    state: &BotChatPaneState,
    id: &str,
    line: &str,
    undone: bool,
    card: BotCard,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let undone = undone || state.card_receipt(&card).is_some();
    let shown = if undone { format!("{line} (undone)") } else { line.to_owned() };
    let busy = state.card_busy(&card).is_some();
    let undo = (!undone).then(|| receipt_answer(format!("bcp-undo-{id}"), "Undo", busy, &card, "undo", cb, p, t));
    receipt(format!("bcp-learned-{id}"), None, &shown, undo, p, t)
}

/// `LessonProposalCard`.
pub(super) fn lesson_card<S: 'static>(
    state: &BotChatPaneState,
    id: &str,
    lesson: &Value,
    status: &str,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let words = json_str(lesson, "lesson").unwrap_or_default();
    let card = BotCard::Lesson { lesson_id: json_str(lesson, "lessonId").unwrap_or_default() };
    let key = format!("bcp-lesson-{id}");
    match if status == "pending" { state.card_receipt(&card).unwrap_or(status) } else { status } {
        "pending" => {}
        "active" => return receipt(key, done_mark(p), &format!("Added lesson: {words}"), None, p, t),
        _ => return receipt(key, mark(&lucide::LIGHTBULB, p), &format!("Not added: {words}"), None, p, t),
    }
    let title = match json_str(lesson, "routineName") {
        Some(name) if !name.is_empty() => format!("I learned something about {name}"),
        _ => "I learned something".to_owned(),
    };
    let busy = state.card_busy(&card).is_some();
    let mut said = vec![(words.clone(), p.text)];
    if let Some(runs) = lesson.get("runs").and_then(Value::as_u64).filter(|runs| *runs > 0) {
        said.push((format!("Based on {runs} recent run{}", if runs == 1 { "" } else { "s" }), p.text2));
    }
    let not_now = (format!("bcp-lesson-not-now-{id}"), "Not now", Variant::Transparent, "dismiss");
    let add = (format!("bcp-lesson-add-{id}"), "Add", Variant::Accent, "keep");
    let actions = [not_now, add]
        .map(|(key, label, variant, decision)| card_button(key, label, variant, busy, &card, decision, cb, p, t));
    let icon = (&lucide::LIGHTBULB, NoticeTone::Neutral);
    note_card(key, format!("Lesson: {words}"), icon, title, Some(lines(said, t)), actions.into(), p, t)
}

fn string_list(value: &Value, key: &str) -> Vec<String> {
    let items = value.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    items.iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// `SettingsChangeReceipt`: "Settings updated · … · Undo".
pub(super) fn settings_receipt<S: 'static>(
    state: &BotChatPaneState,
    id: &str,
    change: &Value,
    status: &str,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let card = BotCard::Settings { change_id: json_str(change, "changeId").unwrap_or_else(|| id.to_owned()) };
    let applied_here = json_str(change, "mode").as_deref() == Some("applied");
    let settled = match status {
        "pending" if !applied_here => "applied",
        "pending" => state.card_receipt(&card).unwrap_or("pending"),
        settled => settled,
    };
    let only_instructions = string_list(change, "fields") == ["instructions"];
    let label = if only_instructions { "Instructions updated" } else { "Settings updated" };
    let mut line = label.to_owned();
    if !only_instructions {
        line.push_str(&format!(" · {}", string_list(change, "lines").join(", ")));
    }
    match settled {
        "restored" => line.push_str(" · Restored"),
        "undo_refused" => line.push_str(" · Changed again since, so not undone"),
        _ => {}
    }
    let undoable = settled == "pending" && change.get("undoable").and_then(Value::as_bool) != Some(false);
    let undo = undoable.then(|| {
        let busy = state.card_busy(&card).is_some();
        let words = if busy { "Undoing…" } else { "Undo" };
        receipt_answer(format!("bcp-settings-undo-{id}"), words, busy, &card, "undo", cb, p, t)
            .label(format!("Undo: {label}"))
    });
    receipt(format!("bcp-settings-change-{id}"), mark(&lucide::SLIDERS_HORIZONTAL, p), &line, undo, p, t)
}

/// `HeldSettingsCard`: a change the Bot asked for that waits for the person.
pub(super) fn held_settings_card<S: 'static>(
    state: &BotChatPaneState,
    change_id: &str,
    change: &Value,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let name = &state.bot_name;
    let card = BotCard::Settings { change_id: change_id.to_owned() };
    let sending = state.card_busy(&card);
    let busy = sending.is_some();
    let fields = string_list(change, "fields");
    let title = held_title(&fields);
    let reason = match json_str(change, "heldReason").as_deref() {
        Some("outside_content") => format!(
            "{name} asked to change its settings after this chat read content from outside it, like a web page or an app's data."
        ),
        Some("widens") => widens_reason(name, &fields),
        _ => format!("{name} asked to change its settings in a run you didn't start."),
    };
    let mut said = vec![(reason, p.text2)];
    let held = held_change_lines(change, &state.bot_id, state.computers.known(), &state.computers.bot_names);
    if !held.lines.is_empty() {
        said.push((held.lines.join(" · "), p.text));
    }
    let mut body = lines(said, t);
    if held.waiting {
        body = body.child(text("Loading computer details…".to_owned(), t.small, p.text2).role("status").wrap());
    }
    if let Some(warning) = held.shared_warning {
        body = body.child(text(warning, t.small, p.text2).wrap());
    }
    let instructions = json_str(change, "instructions");
    if let Some(proposed) = &instructions {
        // The whole proposed text shows before Apply can replace the Bot's instructions with it.
        let replaces = format!("Apply replaces {name}'s instructions with this text.");
        let whole = text(proposed.clone(), t.small, p.text).key("bcp-held-instructions").min_w(0.0).wrap();
        body = body.child(text(replaces, t.small, p.text2).wrap()).child(
            col()
                .w_full()
                .min_w(0.0)
                .max_h(192.0)
                .scroll(ScrollSpec::default())
                .radius(RADII.control)
                .fill(p.control)
                .px(10.0)
                .py(8.0)
                .child(whole),
        );
    }
    let answer = |key: &str, label: &str, variant: Variant, disabled: bool, decision: &str| {
        card_button(key.to_owned(), label, variant, disabled, &card, decision, cb, p, t)
    };
    let mut actions = vec![answer("bcp-held-dismiss", "Dismiss", Variant::Transparent, busy, "dismiss")];
    if let Some(instructions) = instructions {
        let edit = BotChatPaneAction::EditHeldInstructions { change_id: change_id.to_owned(), instructions };
        actions.push(button("bcp-held-edit", "Edit", Variant::Filled, Size::Small, busy, cb.clone(), edit, p, t));
    }
    let apply = if sending == Some("apply") { "Applying…" } else { "Apply" };
    actions.push(answer("bcp-held-apply", apply, Variant::Accent, busy || held.waiting, "apply"));
    let icon = (&lucide::SLIDERS_HORIZONTAL, NoticeTone::Neutral);
    note_card("bcp-held-settings", title, icon, title, Some(body), actions, p, t)
}

/// One routine of `RoutinesSkippedCard`: Run now runs it once, now.
pub(super) fn skipped_routine_row<S: 'static>(
    state: &BotChatPaneState,
    id: &str,
    routine: &BotSkippedRoutineEntry,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let card = BotCard::SkippedRoutine { routine_id: routine.routine_id.clone() };
    let key = format!("bcp-skipped-{id}-{}", routine.routine_id);
    if state.card_receipt(&card).is_some() {
        return receipt(key, done_mark(p), &format!("Started: {}", routine.name), None, p, t).role("status");
    }
    let times = if routine.count == 1 { "once".to_owned() } else { format!("{} times", routine.count) };
    let busy = state.card_busy(&card).is_some();
    let words = if busy { "Starting…" } else { "Run now" };
    let run = receipt_answer(format!("{key}-run"), words, busy, &card, "run_now", cb, p, t)
        .label(format!("Run now: {}", routine.name));
    let line = format!("Skipped while paused ({times}): {}", routine.name);
    receipt(key, mark(&lucide::CALENDAR_CLOCK, p), &line, Some(run), p, t)
}

/// `WakeUpChip`: Cancel shows only while the wake-up still waits.
pub(super) fn wake_up_row<S: 'static>(
    state: &BotChatPaneState,
    id: &str,
    wake_up_id: &str,
    fire_at: i64,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let when = crate::wake_ups::bot_wake_up_when(fire_at, state.now_ms);
    let card = BotCard::WakeUp { wake_up_id: wake_up_id.to_owned() };
    // Shown at once; the line comes back when the cancel fails.
    let cancelled = state.card_busy(&card).is_some() || state.card_receipt(&card).is_some();
    let line = if cancelled { format!("Wake-up {when} (cancelled)") } else { format!("Wake-up {when}") };
    let offered = !cancelled && fire_at > state.now_ms && state.waiting_wake_ups.contains(wake_up_id);
    let cancel = offered.then(|| {
        receipt_answer(format!("bcp-wakeup-cancel-{id}"), "Cancel", false, &card, "cancel", cb, p, t)
            .label(format!("Cancel wake-up {when}"))
    });
    receipt(format!("bcp-wakeup-{id}"), mark(&lucide::ALARM_CLOCK, p), &line, cancel, p, t)
}

/// `Callout`: a message across the column with its answers at the end.
pub(crate) fn callout(content: El, message: String, tone: Option<Tone>, actions: Vec<El>, p: &Pal, t: &Type) -> El {
    let (fill, ink) = tone.map_or((p.well, p.text2), |tone| (p.status(tone).surface, p.status(tone).ink));
    content
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.card)
        .fill(fill)
        .child(text(message, t.small, ink).grow(1.0).min_w(0.0).wrap())
        .children(actions)
}

pub(super) fn saved_resume_callout<S: 'static>(state: &BotChatPaneState, cb: &Cb<S>, p: &Pal, t: &Type) -> El {
    let retries = state.saved_resumes.iter().map(|attempt| {
        button(
            format!("bcp-retry-saved-{}", attempt.request_id),
            "Retry saved Resume",
            Variant::Filled,
            Size::Small,
            state.resume_sending,
            cb.clone(),
            BotChatPaneAction::RetrySavedResume { request_id: attempt.request_id.clone() },
            p,
            t,
        )
    });
    let message =
        "A saved Resume request is awaiting confirmation. Retry keeps its original request and cost acknowledgement.";
    callout(row().key("bcp-saved-resume").role("status"), message.to_owned(), None, retries.collect(), p, t)
}

pub(super) fn interrupted_card<S: 'static>(
    state: &BotChatPaneState,
    session: &BotSessionState,
    cb: &Cb<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let access_changed = session.blocked() == Some("access_changed");
    let act = |key: &str, label: &str, variant: Variant, action: BotChatPaneAction| {
        button(key, label, variant, Size::Small, false, cb.clone(), action, p, t)
    };
    let dismiss = act("bcp-interrupted-dismiss", "Dismiss", Variant::Transparent, BotChatPaneAction::Dismiss);
    let go_on = if access_changed {
        act("bcp-interrupted-settings", "Open Settings", Variant::Accent, BotChatPaneAction::OpenBotSettings)
    } else {
        act("bcp-interrupted-resume", "Resume", Variant::Accent, BotChatPaneAction::Resume)
    };
    interrupted("bcp-interrupted-card", &state.bot_name, access_changed, vec![dismiss, go_on], p, t)
}

/// `BotInterruptedCard`'s look.
pub(crate) fn interrupted(key: &str, bot_name: &str, access_changed: bool, actions: Vec<El>, p: &Pal, t: &Type) -> El {
    let body = access_changed.then(|| lines([(BOT_ACCESS_CHANGED_TEXT.to_owned(), p.text2)], t));
    let icon = (&lucide::PAUSE, NoticeTone::Warning);
    note_card(key, format!("{bot_name} was interrupted"), icon, BOT_INTERRUPTED_TEXT, body, actions, p, t)
}

/// `BotPausedCard`'s look.
pub(crate) fn paused(key: &str, bot_name: &str, resume: El, p: &Pal, t: &Type) -> El {
    let title = format!("{bot_name} is paused.");
    let line = format!("{bot_name} won’t reply or run routines until you resume it.");
    let icon = (&lucide::PAUSE, NoticeTone::Neutral);
    note_card(key, title.clone(), icon, title, Some(lines([(line, p.text2)], t)), vec![resume], p, t)
}

/// A reply that failed, with Retry where its message is known.
pub(crate) fn failed_turn(
    key: String,
    label: String,
    title: String,
    why: Option<String>,
    retry: Option<El>,
    p: &Pal,
    t: &Type,
) -> El {
    let icon = (&lucide::CIRCLE_ALERT, NoticeTone::Red);
    let body = why.map(|why| lines([(why, p.text2)], t));
    note_card(key, label, icon, title, body, retry.into_iter().collect(), p, t)
}

/// "You stopped this reply." and other lines nobody said.
pub(crate) fn stopped_note(key: String, p: &Pal, t: &Type) -> El {
    quiet_note(key, "You stopped this reply.", p, t)
}
