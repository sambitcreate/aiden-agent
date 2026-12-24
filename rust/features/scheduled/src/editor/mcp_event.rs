//! The fields of an "MCP push event" task: which server and event it waits for, and an optional
//! JavaScript filter (`McpEventTriggerFields`).

use aiden_schedule::mcp_push::McpPushEventDescriptor;
use aiden_schedule::trigger::ScheduledTaskTrigger;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::settings::FieldLayout;
use rune::{El, col, row};

use super::checks::{code_area, dry_run};
use super::controls::{
    Opt, field_error, mcp_event_access, mcp_event_focus, mcp_filter_access, mcp_filter_focus, mcp_uri_access,
    mcp_uri_focus, opt, row_field, select_control, small,
};
use super::review::editor_submit;
use super::{CodemodeTarget, EditorSelect, ScheduledEditorState, load_mcp_events};
use crate::host::{ScheduledLook, ScheduledViewHost};
use crate::task_view::VisibleMcpServerChoice;

/// The servers to choose from: each usable one, plus the task's own even when it is gone.
fn server_options(servers: &[VisibleMcpServerChoice], server_id: &str) -> Vec<Opt> {
    let mut options: Vec<Opt> = servers
        .iter()
        .filter(|server| server.enabled || server.id == server_id)
        .map(|server| opt(server.id.clone(), server.name.clone()))
        .collect();
    if !server_id.is_empty() && !options.iter().any(|option| option.value == server_id) {
        options.push(opt(server_id, format!("Unavailable connector ({server_id})")));
    }
    options
}

/// `event · uri — description`.
fn event_label(event: &McpPushEventDescriptor) -> String {
    let mut label = event.event.clone();
    if let Some(uri) = event.resource_uri.as_deref().filter(|uri| !uri.is_empty()) {
        label.push_str(&format!(" · {uri}"));
    }
    if let Some(description) = event.description.as_deref().filter(|text| !text.is_empty()) {
        label.push_str(&format!(" — {description}"));
    }
    label
}

pub(super) fn mcp_event_fields<H: ScheduledViewHost>(
    ed: &ScheduledEditorState,
    trigger: &ScheduledTaskTrigger,
    servers: &[VisibleMcpServerChoice],
    look: &ScheduledLook,
) -> Vec<El> {
    let (p, t) = (&look.p, &look.t);
    let ScheduledTaskTrigger::McpEvent { server_id, event, resource_uri, .. } = trigger else {
        return Vec::new();
    };
    let options = server_options(servers, server_id);
    let loading = ed.mcp_events_running.is_some();
    let placeholder = if options.is_empty() { "No servers" } else { "Choose a server" };
    let mut rows = vec![row_field(
        "sched-editor-mcp-server-field",
        "MCP server",
        Some("Choose the connected MCP server that pushes this event."),
        row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .child(
                select_control::<H>(ed, EditorSelect::McpServer, server_id, placeholder, &options, false, look)
                    .grow(1.0),
            )
            .child(
                Button::<H>::new("sched-editor-mcp-load", if loading { "Loading…" } else { "Load events" })
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .disabled(server_id.is_empty() || loading)
                    .on_press(|h, _| load_mcp_events(h))
                    .build(p, t),
            ),
        FieldLayout::Split,
        look,
    )];
    if let Some(error) = &ed.mcp_events_error {
        rows.push(field_error(error, look));
    }
    if let Some(events) = &ed.mcp_events {
        let control = if events.is_empty() {
            small("No advertised push events found for this server. Enter the event name below.", p.text3, look)
        } else {
            let current = events
                .iter()
                .position(|item| {
                    item.event == *event
                        && item.resource_uri.as_deref().unwrap_or("") == resource_uri.as_deref().unwrap_or("")
                })
                .map(|index| index.to_string())
                .unwrap_or_default();
            let options: Vec<Opt> =
                events.iter().enumerate().map(|(index, item)| opt(index.to_string(), event_label(item))).collect();
            select_control::<H>(ed, EditorSelect::McpEvent, &current, "Pick an advertised event", &options, false, look)
        };
        rows.push(row_field(
            "sched-editor-mcp-advertised-field",
            "Advertised events",
            None,
            control,
            FieldLayout::Vertical,
            look,
        ));
    }
    rows.push(row_field(
        "sched-editor-mcp-event-field",
        "Event",
        Some("Notification or push event name, such as notifications/resources/updated."),
        input_submitting::<H>(
            "sched-editor-mcp-event",
            "MCP event name",
            &ed.mcp_event,
            mcp_event_access::<H>,
            "notifications/resources/updated",
            (false, false),
            Focus { focused: ed.focused == Some("mcp_event"), set: mcp_event_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ),
        FieldLayout::Split,
        look,
    ));
    rows.push(row_field(
        "sched-editor-mcp-uri-field",
        "Resource URI",
        Some("Optional. Used when subscribing to a specific MCP resource."),
        input_submitting::<H>(
            "sched-editor-mcp-uri",
            "MCP resource URI",
            &ed.mcp_uri,
            mcp_uri_access::<H>,
            "file:///path/to/resource",
            (false, false),
            Focus { focused: ed.focused == Some("mcp_uri"), set: mcp_uri_focus::<H> },
            Some(editor_submit::<H>),
            p,
            t,
        ),
        FieldLayout::Split,
        look,
    ));
    rows.push(row_field(
        "sched-editor-mcp-filter-field",
        "JS filter (optional)",
        Some("Optional zero-token QuickJS filter receiving input.event. Return { wake: { prompt } } to run the task, or nothing to ignore the event."),
        col()
            .w_full()
            .gap(8.0)
            .child(code_area::<H>(
                "sched-editor-mcp-filter",
                "MCP event JS filter code",
                &ed.mcp_filter,
                mcp_filter_access::<H>,
                "return { wake: Boolean(input.event) };",
                false,
                4.0,
                Focus { focused: ed.focused == Some("mcp_filter"), set: mcp_filter_focus::<H> },
                look,
            ))
            .child(dry_run::<H>(ed, CodemodeTarget::McpFilter, look)),
        FieldLayout::Vertical,
        look,
    ));
    rows
}
