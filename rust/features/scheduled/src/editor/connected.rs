//! The fields of a task that runs on a connected app's news, or when its link is called.

use aiden_schedule::trigger::{
    ConnectorWatchCondition, SCHEDULED_TASK_CONNECTOR_INTERVALS, ScheduledTaskTrigger, format_watch_interval,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Density, Focus, input_submitting, textarea};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, col};

use super::controls::*;
use super::review::editor_submit;
use super::{EditorAction, EditorSelect, ScheduledEditorState};
use crate::host::{ScheduledLook, ScheduledViewHost};
use crate::task_view::{CONNECTOR_FILTER_CHARS, CONNECTOR_TIMEZONE_CHARS};

pub(super) fn connector_fields<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    trigger: &ScheduledTaskTrigger,
    look: &ScheduledLook,
) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let ScheduledTaskTrigger::Connector { condition, source, source_choice_id, every_minutes } = trigger else {
        return Vec::new();
    };
    let email = matches!(condition, ConnectorWatchCondition::Email { .. });
    let saved_kind = match ed.initial.trigger.clone().flatten() {
        Some(ScheduledTaskTrigger::Connector { condition: c, .. }) => {
            Some(matches!(c, ConnectorWatchCondition::Email { .. }))
        }
        _ => None,
    };
    let keeps_saved = source_choice_id.is_none() && saved_kind == Some(email);
    let chosen = source_choice_id.is_some() || keeps_saved;
    let mut rows = vec![row_field(
        "sched-editor-watch",
        "Watch",
        Some(
            "Mail reads a mailbox through iMCP on a Mac. Calendar reads a calendar through Composio. Checks use only connections you already opened in Settings → Skills & Connectors → Connectors and never sign in.",
        ),
        select_control::<H>(
            ed,
            EditorSelect::ConnectorKind,
            if email { "email" } else { "calendar" },
            "",
            &[opt("email", "New mail"), opt("calendar", "Upcoming calendar events")],
            false,
            look,
        ),
        FieldLayout::Split,
        look,
    )];
    let finding = ed.finding_sources.is_some();
    let source_text = if finding {
        "Asking your connectors…".to_owned()
    } else if chosen {
        format!("{} · {} · {}", source.provider_label, source.account_label, source.resource_label)
    } else {
        "Not chosen yet.".to_owned()
    };
    rows.push(row_field(
        "sched-editor-source",
        "Source",
        Some(&source_text),
        Button::<H>::new(
            "sched-editor-find-sources",
            if finding {
                "Stop finding"
            } else if chosen {
                "Find a different source"
            } else {
                "Find sources"
            },
        )
        .size(Size::Small)
        .variant(Variant::Filled)
        .on_press(move |h, _| if finding { super::stop_finding_sources(h) } else { super::find_sources(h) })
        .build(p, t),
        FieldLayout::Trailing,
        look,
    ));
    if let Some(list) = &ed.connector_sources {
        let template = if email { "mail_messages" } else { "calendar_upcoming" };
        let choices: Vec<Opt> = list
            .choices
            .iter()
            .filter(|c| c.template_id == template && c.available)
            .map(|c| opt(c.id.clone(), format!("{} · {} · {}", c.provider_label, c.account_label, c.resource_label)))
            .collect();
        let mut body = col().gap(4.0).w_full();
        if choices.is_empty() {
            body = body.child(small(
                format!(
                    "No {} found. Open the connector in Settings → Skills & Connectors → Connectors, then try again.",
                    if email { "mailboxes" } else { "calendars" }
                ),
                p.text3,
                look,
            ));
        } else {
            body = body.child(select_control::<H>(
                ed,
                EditorSelect::ConnectorSource,
                source_choice_id.as_deref().unwrap_or(""),
                "Choose a source",
                &choices,
                false,
                look,
            ));
        }
        for reason in &list.unavailable_reasons {
            body = body.child(small(reason.clone(), p.text3, look));
        }
        rows.push(row_field(
            "sched-editor-connected-source",
            "Connected source",
            None,
            body,
            FieldLayout::Vertical,
            look,
        ));
    }
    if let Some(error) = &ed.connector_error {
        rows.push(small(error.clone(), p.status(Tone::Red).ink, look).role("alert").px(16.0).pb(12.0));
    }
    match condition {
        ConnectorWatchCondition::Email { unread_only, .. } => {
            let too_long = |e: &TextEdit| e.text.chars().count() > CONNECTOR_FILTER_CHARS;
            rows.push(row_field(
                "sched-editor-from",
                "From",
                Some("Optional. Only mail whose sender contains this."),
                input_submitting::<H>(
                    "sched-editor-sender",
                    "Sender contains",
                    &ed.sender,
                    sender_access::<H>,
                    "Anyone",
                    (too_long(&ed.sender), false),
                    Focus { focused: ed.focused == Some("sender"), set: sender_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                ),
                FieldLayout::Split,
                look,
            ));
            rows.push(row_field(
                "sched-editor-subject-field",
                "Subject contains",
                Some("Optional."),
                input_submitting::<H>(
                    "sched-editor-subject",
                    "Subject contains",
                    &ed.subject,
                    subject_access::<H>,
                    "Any subject",
                    (too_long(&ed.subject), false),
                    Focus { focused: ed.focused == Some("subject"), set: subject_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                ),
                FieldLayout::Split,
                look,
            ));
            let on = *unread_only;
            rows.push(row_field(
                "sched-editor-unread",
                "Unread mail only",
                None,
                switch::<H>(
                    "sched-editor-unread-switch",
                    "Unread mail only",
                    on,
                    move |h| {
                        h.scheduled_editor_action(EditorAction::SetUnreadOnly(!on));
                    },
                    p,
                ),
                FieldLayout::Trailing,
                look,
            ));
        }
        ConnectorWatchCondition::Calendar { .. } => {
            rows.push(row_field(
                "sched-editor-look-ahead",
                "Look ahead",
                Some(&format!(
                    "Minutes, from {} to {}.",
                    crate::task_view::CONNECTOR_LOOK_AHEAD_MIN,
                    crate::task_view::CONNECTOR_LOOK_AHEAD_MAX
                )),
                input_submitting::<H>(
                    "sched-editor-look",
                    "Minutes to look ahead",
                    &ed.look_ahead,
                    look_access::<H>,
                    "",
                    (false, false),
                    Focus { focused: ed.focused == Some("look"), set: look_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                ),
                FieldLayout::Split,
                look,
            ));
            rows.push(row_field(
                "sched-editor-calendar-tz",
                "Time zone",
                None,
                input_submitting::<H>(
                    "sched-editor-calendar-timezone",
                    "Calendar time zone",
                    &ed.calendar_timezone,
                    tz_access::<H>,
                    "",
                    (ed.calendar_timezone.text.chars().count() > CONNECTOR_TIMEZONE_CHARS, false),
                    Focus { focused: ed.focused == Some("tz"), set: tz_focus::<H> },
                    Some(editor_submit::<H>),
                    p,
                    t,
                ),
                FieldLayout::Split,
                look,
            ));
        }
    }
    let options: Vec<Opt> =
        SCHEDULED_TASK_CONNECTOR_INTERVALS.iter().map(|m| opt(m.to_string(), format_watch_interval(*m))).collect();
    rows.push(row_field(
        "sched-editor-connector-check-every",
        "Check every",
        Some("The first check only records what's there. The task runs from the next change on."),
        select_control::<H>(ed, EditorSelect::ConnectorEvery, &every_minutes.to_string(), "", &options, false, look),
        FieldLayout::Split,
        look,
    ));
    rows
}

/// The link's gap choices (`LINK_GAPS`, 1–60 minutes).
const LINK_GAPS: [u32; 7] = [1, 2, 5, 10, 15, 30, 60];

/// `LinkTriggerFields`: how a "When its link is called" task treats calls. The link itself is
/// made after saving.
pub(super) fn link_fields<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    trigger: &ScheduledTaskTrigger,
    look: &ScheduledLook,
) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let ScheduledTaskTrigger::Webhook { gap_minutes, .. } = trigger else {
        return Vec::new();
    };
    let mut rows = vec![row_field(
        "sched-editor-link",
        "Link",
        Some(
            "After you save, the task's details give you a private link on Aiden On The Go's address to call with a POST. Calls work only while Aiden On The Go is on.",
        ),
        small("Made after saving", p.text2, look),
        FieldLayout::Split,
        look,
    )];
    let mut gaps: Vec<u32> = LINK_GAPS.to_vec();
    if !gaps.contains(gap_minutes) {
        gaps.push(*gap_minutes);
    }
    gaps.sort_unstable();
    let options: Vec<Opt> = gaps.iter().map(|m| opt(m.to_string(), format_watch_interval(*m))).collect();
    rows.push(row_field(
        "sched-editor-link-gap-field",
        "At most every",
        Some("Calls that arrive sooner wait and run together, up to 20."),
        select_control::<H>(ed, EditorSelect::LinkGap, &gap_minutes.to_string(), "", &options, false, look),
        FieldLayout::Split,
        look,
    ));
    rows.push(row_field(
        "sched-editor-link-filters-field",
        "Only when",
        Some("One field = value per line, from the JSON body (like action = opened). Calls that don't match are logged and ignored."),
        textarea::<H>(
            "sched-editor-link-filters",
            "Filters for calls",
            &ed.link_filters,
            link_filters_access::<H>,
            "action = opened",
            (false, false),
            Density::Default,
            Focus { focused: ed.focused == Some("link_filters"), set: link_filters_focus::<H> },
            p,
            t,
        )
        .min_h(64.0)
        .w_full(),
        FieldLayout::Vertical,
        look,
    ));
    rows.push(row_field(
        "sched-editor-link-fields-field",
        "Fields to pass",
        Some("Comma-separated. Only these reach Aiden; empty passes the body, cut to 4,000 characters. Credential-looking values are always withheld."),
        input_submitting::<H>(
            "sched-editor-link-fields",
            "Fields to pass to Aiden",
            &ed.link_fields,
            link_fields_access::<H>,
            "pull_request.title, sender.login",
            (false, false),
            Focus { focused: ed.focused == Some("link_fields"), set: link_fields_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ),
        FieldLayout::Split,
        look,
    ));
    rows.push(row_field(
        "sched-editor-link-dedupe-field",
        "Same call when",
        Some("Calls with the same value in this field count once."),
        input_submitting::<H>(
            "sched-editor-link-dedupe",
            "Field that identifies a repeated call",
            &ed.link_dedupe,
            link_dedupe_access::<H>,
            "delivery.id",
            (false, false),
            Focus { focused: ed.focused == Some("link_dedupe"), set: link_dedupe_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ),
        FieldLayout::Split,
        look,
    ));
    rows.push(row_field(
        "sched-editor-link-signature-field",
        "Signature header",
        Some("Optional. Calls must carry sha256=<HMAC of the body> in this header; you get the secret with the link."),
        input_submitting::<H>(
            "sched-editor-link-signature",
            "Header that carries the signature",
            &ed.link_signature,
            link_signature_access::<H>,
            "x-signature-256",
            (false, false),
            Focus { focused: ed.focused == Some("link_signature"), set: link_signature_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ),
        FieldLayout::Split,
        look,
    ));
    rows
}
